//! Unix permission arguments of the checked operations (language.md, section 40.7).

use rcl_diag::Code;
use rcl_syntax::ast::{Decl, Defaults, Expr, GroupPart, Property};

use crate::Finding;
use crate::tree::{Node, Tree, properties, value};

/// Only these operations accept a permission mask. A local operation can
/// use the same name and give its argument an entirely different meaning.
fn permissions(name: &str, arg: &str) -> bool {
    match name {
        "prelude/directory" => matches!(arg, "mode" | "fullMode"),
        "prelude/file"
        | "prelude/file.line"
        | "prelude/file.block"
        | "prelude/random.string"
        | "prelude/net.download"
        | "ini/option"
        | "ini/section"
        | "tls/privateKey"
        | "tls/request"
        | "tls/selfSigned" => arg == "mode",
        _ => false,
    }
}

/// `RCL7024` reports the written literal once, even when several steps use it.
pub(crate) fn octal_file_mode(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    for decl in &tree.file.declarations {
        if let Decl::Defaults(defaults) = decl {
            entries(tree, defaults, out);
        }
    }
    tree.walk(&mut |node, _| match node {
        Node::Invoke(invoke) => {
            let Some(name) = tree.standard_name(tree.head(invoke)) else {
                return;
            };
            for property in properties(invoke) {
                literal(
                    tree,
                    property,
                    Some(invoke.head[0].span.start),
                    |arg| permissions(&name, arg),
                    out,
                );
            }
        }
        Node::Group(group) => {
            for part in &group.parts {
                if let GroupPart::Defaults(defaults) = part {
                    entries(tree, defaults, out);
                }
            }
        }
        _ => {}
    });
}

fn entries(tree: &Tree<'_>, defaults: &Defaults, out: &mut Vec<Finding>) {
    if defaults.operations.is_empty() {
        return;
    }
    for property in &defaults.entries {
        literal(
            tree,
            property,
            None,
            |arg| {
                defaults.operations.iter().all(|head| {
                    tree.standard_name(head)
                        .is_some_and(|name| permissions(&name, arg))
                })
            },
            out,
        );
    }
}

fn literal(
    tree: &Tree<'_>,
    property: &Property,
    owner: Option<u32>,
    permission: impl Fn(&str) -> bool,
    out: &mut Vec<Finding>,
) {
    let (Property::Arg { name, .. } | Property::Fields { name, .. }) = property else {
        return;
    };
    for arg in ["mode", "fullMode"] {
        let Some(mut expr) = value([property], arg) else {
            continue;
        };
        while let Expr::Paren { inner, .. } = expr {
            expr = inner;
        }
        let Expr::Int(span) = expr else {
            continue;
        };
        if !permission(arg) {
            continue;
        }
        let digits = &tree.source.text()[span.start as usize..span.end as usize];
        // An octal literal starts with 0o and cannot parse as decimal.
        let Ok(bits) = digits.parse::<u64>() else {
            continue;
        };
        let octal = format!("0o{bits:03o}");
        let message = match bits {
            0..=0o777 => format!("write the decimal permissions {digits} as {octal}"),
            0o1000..=0o7777 => format!(
                "decimal {digits} means {octal} and sets special permission bits. Check the intended permissions"
            ),
            _ => format!("decimal {digits} means {octal}, outside the range of file permissions"),
        };
        let path = if name.name == "args" {
            format!("args.{arg}")
        } else {
            arg.to_owned()
        };
        let mut finding =
            tree.finding(Code::OctalFileMode, span.start, message, owner, Some(&path));
        if bits <= 0o777 {
            finding.fix = Some((*span, octal));
        }
        out.push(finding);
    }
}
