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

/// Type descriptor passed to the runtime for an eager call, if required.
pub fn call_type<'a>(name: &str, result: &'a Type) -> Option<&'a Type> {
    match name {
        "convert" | "bind" | "json.decode" | "yaml.decode" => Some(result),
        "sortBy" => match result {
            Type::List(item) => Some(item),
            _ => None,
        },
        _ => None,
    }
}

/// A null literal has no name that can be used as an explicit target type.
fn schema(mut ty: &Type) -> bool {
    while let Type::List(inner) | Type::Map(inner) | Type::Nullable(inner) = ty {
        ty = inner;
    }
    *ty != Type::Null
}

/// Check an eager call against the supported signatures before invoking
/// its native or constant implementation. Arguments are in source order.
pub fn valid_call(name: &str, args: &[Expr], indices: &[u32], result: &Type) -> bool {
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
    if generic_function(name) {
        return valid_generic(name, &inputs, result);
    }
    if name == "convert" {
        return schema(result)
            && matches!(inputs.as_slice(), [Some(from)] if from.converts_to(result));
    }
    if name == "bind" {
        return result.contains_record()
            && matches!(
                inputs.as_slice(),
                [Some(Type::Map(_) | Type::Record(_) | Type::Any)]
            );
    }
    if matches!(name, "json.decode" | "yaml.decode") {
        return schema(result)
            && matches!(inputs.as_slice(), [Some(Type::String), Some(Type::String)]);
    }
    if name == "sha256" {
        return *result == Type::String
            && matches!(inputs.as_slice(), [Some(Type::String | Type::Bytes)]);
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

/// Generic calls with a single inferred type parameter. Variadic
/// arguments occupy consecutive slots in the parameter array.
pub fn generic_function(name: &str) -> bool {
    matches!(
        name,
        "at" | "first"
            | "last"
            | "flatten"
            | "concat"
            | "unique"
            | "reverse"
            | "take"
            | "drop"
            | "chunk"
            | "keys"
            | "values"
            | "merge"
            | "pick"
            | "omit"
            | "emptyMap"
            | "sort"
            | "sortBy"
            | "min"
            | "max"
            | "json"
            | "yaml"
            | "expose"
    )
}

fn valid_generic(name: &str, inputs: &[Option<&Type>], result: &Type) -> bool {
    use Type::{Int, List, Map, String};
    match (name, inputs) {
        ("json", [Some(_), Some(Int)]) | ("yaml", [Some(_)]) => *result == String,
        ("first" | "last", [Some(List(item))])
        | ("at", [Some(List(item)), Some(Int)])
        | ("at", [Some(Map(item)), Some(String)]) => item.as_ref() == result,
        ("flatten", [Some(List(item))]) => matches!(result, List(_)) && item.as_ref() == result,
        ("concat", [_, _, ..]) => {
            matches!(result, List(_)) && inputs.iter().all(|t| *t == Some(result))
        }
        ("unique" | "reverse", [Some(List(_))]) | ("take" | "drop", [Some(List(_)), Some(Int)]) => {
            inputs[0] == Some(result)
        }
        ("min" | "max", [Some(List(item))]) => item.ordered() && item.as_ref() == result,
        ("min" | "max", [_, ..]) => result.ordered() && inputs.iter().all(|t| *t == Some(result)),
        ("sortBy", [Some(List(item)), Some(String)]) => {
            item.record().is_some() && inputs[0] == Some(result)
        }
        ("sort", [Some(List(item))]) => item.ordered() && inputs[0] == Some(result),
        ("chunk", [Some(List(_)), Some(Int)]) => {
            matches!(result, List(t) if inputs[0] == Some(t.as_ref()))
        }
        ("keys", [Some(Map(_))]) => matches!(result, List(t) if **t == String),
        ("values", [Some(Map(item))]) => matches!(result, List(t) if t == item),
        ("merge", [_, ..]) => matches!(result, Map(_)) && inputs.iter().all(|t| *t == Some(result)),
        ("pick" | "omit", [Some(Map(_)), Some(List(t))]) => {
            **t == String && inputs[0] == Some(result)
        }
        ("emptyMap", []) => matches!(result, Map(_)),
        // `expose` returns its argument with a mark for the checker
        // (language.md, section 24.4).
        ("expose", [Some(value)]) => *value == result,
        _ => false,
    }
}
