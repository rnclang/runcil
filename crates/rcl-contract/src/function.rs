//! Function signatures from the pinned standard library contract.
use crate::{Error, Node, flag, keys, text_of};

/// A function. Only `render` derives its signature from a template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Function {
    /// The qualified name, such as `json.decode`.
    pub name: String,
    /// An additional binding rule such as `render` or `convert`.
    pub rule: Option<String>,
    /// Signatures in the order in which the checker tries them.
    pub signatures: Vec<Signature>,
}

/// A signature whose types still use the language's type notation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    /// The type parameters in declaration order.
    pub parameters: Vec<TypeParameter>,
    /// The arguments in declaration order.
    pub arguments: Vec<FunctionArg>,
    /// The result type.
    pub returns: String,
    /// Whether a call can return a missing value.
    pub returns_missing: bool,
}

/// A named type variable of a function signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeParameter {
    /// The name used in the signature.
    pub name: String,
    /// The class of types the parameter accepts, if restricted.
    pub constraint: Option<String>,
    /// Whether a caller must write the type argument.
    pub explicit: bool,
}

/// A function argument, including its binding and evaluation rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionArg {
    /// The spelling of the argument label.
    pub name: String,
    /// The expected type.
    pub ty: String,
    /// The default in the contract, if any.
    pub default: Option<String>,
    /// Whether a label is required.
    pub named: bool,
    /// Whether the argument can take multiple values.
    pub variadic: bool,
    /// Whether evaluation waits until the function needs this argument.
    pub lazy: bool,
    /// Whether the value can be missing.
    pub missing: bool,
    /// Lower bound for a numeric argument.
    pub minimum: Option<i64>,
    /// Upper bound for a numeric argument.
    pub maximum: Option<i64>,
    /// Required format of a string argument.
    pub format: Option<String>,
}

fn text(node: &Node, key: &str) -> Result<Option<String>, Error> {
    node.get(key)
        .map(|_| text_of(node, key).map(str::to_owned))
        .transpose()
}

fn bound(node: &Node, key: &str) -> Result<Option<i64>, Error> {
    node.get(key)
        .map(|_| {
            text_of(node, key)?
                .parse()
                .map_err(|_| Error(format!("expected an integer for {key}")))
        })
        .transpose()
}

fn list<'a>(node: &'a Node, key: &str) -> Result<&'a [Node], Error> {
    match node.get(key) {
        None => Ok(&[]),
        Some(items) => items
            .as_seq()
            .ok_or_else(|| Error(format!("{key} must be a sequence"))),
    }
}

impl Function {
    pub(super) fn read(name: &str, node: &Node) -> Result<Self, Error> {
        let rule = text(node, "rule")?;
        let signatures = if node.get("overloads").is_some() {
            keys(node, name, &["rule", "overloads", "errors"])?;
            let nodes = list(node, "overloads")?;
            if nodes.is_empty() {
                return Err(Error(format!("{name} has no signatures")));
            }
            nodes.iter().map(signature).collect::<Result<_, _>>()?
        } else if rule.as_deref() == Some("render") {
            keys(node, name, &["rule"])?;
            Vec::new()
        } else {
            vec![signature(node)?]
        };
        Ok(Self {
            name: name.to_owned(),
            rule,
            signatures,
        })
    }
}

fn signature(node: &Node) -> Result<Signature, Error> {
    keys(
        node,
        "a function signature",
        &[
            "typeParameters",
            "arguments",
            "returns",
            "returnsMissing",
            "rule",
            "errors",
        ],
    )?;
    let mut parameters = Vec::new();
    for p in list(node, "typeParameters")? {
        keys(p, "a type parameter", &["name", "constraint", "explicit"])?;
        parameters.push(TypeParameter {
            name: text_of(p, "name")?.to_owned(),
            constraint: text(p, "constraint")?,
            explicit: flag(p, "explicit")?,
        });
    }
    let mut arguments = Vec::new();
    for a in list(node, "arguments")? {
        keys(
            a,
            "a function argument",
            &[
                "name", "type", "default", "named", "variadic", "lazy", "missing", "minimum",
                "maximum", "format",
            ],
        )?;
        arguments.push(FunctionArg {
            name: text_of(a, "name")?.to_owned(),
            ty: text_of(a, "type")?.to_owned(),
            default: text(a, "default")?,
            named: flag(a, "named")?,
            variadic: flag(a, "variadic")?,
            lazy: flag(a, "lazy")?,
            missing: flag(a, "missing")?,
            minimum: bound(a, "minimum")?,
            maximum: bound(a, "maximum")?,
            format: text(a, "format")?,
        });
    }
    Ok(Signature {
        parameters,
        arguments,
        returns: text_of(node, "returns")?.to_owned(),
        returns_missing: flag(node, "returnsMissing")?,
    })
}
