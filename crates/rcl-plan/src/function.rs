//! Signatures accepted by the plan for eager standard calls. The front
//! end binds argument names using the contract. A plan reader must be
//! able to reject an invalid argument layout without loading that file.

use crate::{Expr, Type};

/// The input and result types of a standard function with a single
/// concrete signature, in parameter order.
pub fn fixed_signature(name: &str) -> Option<(Vec<Type>, Type)> {
    use Type::{Bool, Bytes, Float, Int, String};
    Some(match name {
        "trim" | "lower" | "upper" | "quote.rcl" | "quote.sh" | "escape.html" | "escape.xml"
        | "escape.url" | "regex.escape" => (vec![String], String),
        "lines" => (vec![String], Type::list(String)),
        "split" | "regex.split" | "regex.find" => (vec![String, String], Type::list(String)),
        "regex.findAll" => (vec![String, String], Type::list(Type::list(String))),
        "join" => (vec![Type::list(String), String], String),
        "replace" | "regex.replace" => (vec![String, String, String], String),
        "startsWith" | "endsWith" | "contains" | "regex.matches" | "version.lt" | "version.le"
        | "version.eq" | "version.ge" | "version.gt" => (vec![String, String], Bool),
        "floor" | "ceil" | "round" => (vec![Float], Int),
        "base64.encode" | "hex.encode" => (vec![Bytes], String),
        "base64.decode" | "hex.decode" => (vec![String], Bytes),
        _ => return None,
    })
}

pub(super) fn valid_call(name: &str, args: &[Expr], indices: &[u32], result: &Type) -> bool {
    if !indices.is_empty() && indices.len() != args.len() {
        return false;
    }
    let mut inputs = vec![None; args.len()];
    for (i, arg) in args.iter().enumerate() {
        let index = indices.get(i).map_or(i, |&j| j as usize);
        let Some(slot) = inputs.get_mut(index) else {
            return false;
        };
        if slot.replace(&arg.ty).is_some() {
            return false;
        }
    }
    if name == "len" {
        return *result == Type::Int
            && matches!(
                inputs.as_slice(),
                [Some(
                    Type::String | Type::Bytes | Type::List(_) | Type::Map(_)
                )]
            );
    }
    fixed_signature(name).is_some_and(|(params, out)| {
        out == *result && inputs.into_iter().eq(params.iter().map(Some))
    })
}
