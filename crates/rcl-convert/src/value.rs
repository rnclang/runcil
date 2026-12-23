//! The values of a playbook as Ansible reads them: the plain scalars of
//! YAML 1.1, strings with Jinja2 parts, and values under `!vault`.

use crate::yaml::{Kind, Node};

/// What a scalar of YAML means to Ansible.
#[derive(Debug, Clone, PartialEq)]
pub enum Scalar {
    /// A string without a Jinja2 part.
    Str(String),
    /// An integer.
    Int(i64),
    /// A floating point number, as it was written.
    Float(String),
    /// `yes`, `no`, `true`, `false`, `on`, `off` and their spellings.
    Bool(bool),
    /// `~`, `null` or nothing.
    Null,
    /// A string that holds `{{`, `{%` or `{#`: a template of Jinja2.
    Template(String),
    /// A value under `!vault`.
    Vault,
}

/// Reads a scalar node. Plain scalars resolve as YAML 1.1 does, which is
/// what Ansible uses: `yes` is a Boolean and `0644` is the octal 420.
pub fn scalar(node: &Node) -> Option<Scalar> {
    let Kind::Scalar(s) = &node.kind else {
        return None;
    };
    match s.tag.as_deref() {
        Some("!vault") => return Some(Scalar::Vault),
        Some("!unsafe") => return Some(Scalar::Str(s.text.clone())),
        // Ansible still puts values into a string under !!str.
        Some("!!str" | "tag:yaml.org,2002:str") => return Some(text(&s.text)),
        _ => {}
    }
    if !s.plain {
        return Some(text(&s.text));
    }
    Some(plain(&s.text))
}

/// A string: a template if it has a part of Jinja2.
pub fn text(s: &str) -> Scalar {
    if s.contains("{{") || s.contains("{%") || s.contains("{#") {
        Scalar::Template(s.to_owned())
    } else {
        Scalar::Str(s.to_owned())
    }
}

/// The value of a plain scalar by the rules of YAML 1.1.
pub fn plain(s: &str) -> Scalar {
    match s {
        "" | "~" | "null" | "Null" | "NULL" => return Scalar::Null,
        "yes" | "Yes" | "YES" | "true" | "True" | "TRUE" | "on" | "On" | "ON" => {
            return Scalar::Bool(true);
        }
        "no" | "No" | "NO" | "false" | "False" | "FALSE" | "off" | "Off" | "OFF" => {
            return Scalar::Bool(false);
        }
        _ => {}
    }
    if let Some(n) = int(s) {
        return Scalar::Int(n);
    }
    if is_float(s) {
        return Scalar::Float(s.to_owned());
    }
    text(s)
}

/// An integer of YAML 1.1: decimal, `0b`, `0x`, or octal with a leading 0.
fn int(s: &str) -> Option<i64> {
    let (negative, digits) = match s.as_bytes().first()? {
        b'-' => (true, &s[1..]),
        b'+' => (false, &s[1..]),
        _ => (false, s),
    };
    if digits.is_empty() || digits.starts_with('_') {
        return None;
    }
    let clean: String = digits.chars().filter(|&c| c != '_').collect();
    let value = if let Some(bin) = clean.strip_prefix("0b") {
        i64::from_str_radix(bin, 2).ok()?
    } else if let Some(hex) = clean.strip_prefix("0x") {
        i64::from_str_radix(hex, 16).ok()?
    } else if clean.len() > 1 && clean.starts_with('0') {
        i64::from_str_radix(&clean[1..], 8).ok()?
    } else if clean.bytes().all(|b| b.is_ascii_digit()) {
        clean.parse().ok()?
    } else {
        return None;
    };
    Some(if negative { -value } else { value })
}

fn is_float(s: &str) -> bool {
    let body = s.strip_prefix(['-', '+']).unwrap_or(s);
    if matches!(body, ".inf" | ".Inf" | ".INF") || matches!(s, ".nan" | ".NaN" | ".NAN") {
        return true;
    }
    let (mantissa, exponent) = match body.find(['e', 'E']) {
        Some(i) => (&body[..i], Some(&body[i + 1..])),
        None => (body, None),
    };
    let Some((whole, fraction)) = mantissa.split_once('.') else {
        return false;
    };
    let digits = |p: &str| p.bytes().all(|b| b.is_ascii_digit() || b == b'_');
    let mantissa_ok = (whole.is_empty() || (digits(whole) && whole.as_bytes()[0].is_ascii_digit()))
        && digits(fraction)
        && !(whole.is_empty() && fraction.is_empty());
    let exponent_ok = exponent.is_none_or(|e| {
        let e = e.strip_prefix(['-', '+']).unwrap_or(e);
        !e.is_empty() && e.bytes().all(|b| b.is_ascii_digit())
    });
    mantissa_ok && exponent_ok
}

/// The name of a variable if `s` is exactly one Jinja2 expression that is
/// a name, such as `{{ packages }}`.
pub fn single_name(s: &str) -> Option<&str> {
    let inner = s.trim().strip_prefix("{{")?.strip_suffix("}}")?.trim();
    is_name(inner).then_some(inner)
}

/// A part of a template that inserts only names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    /// Text that is kept as it is.
    Text(String),
    /// `{{ name }}`.
    Name(String),
}

/// The parts of a template whose every expression is one name, or `None`
/// for any other template.
pub fn parts(s: &str) -> Option<Vec<Part>> {
    if s.contains("{%") || s.contains("{#") {
        return None;
    }
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(at) = rest.find("{{") {
        if at > 0 {
            out.push(Part::Text(rest[..at].to_owned()));
        }
        let after = &rest[at + 2..];
        let end = after.find("}}")?;
        let name = after[..end].trim();
        if !is_name(name) {
            return None;
        }
        out.push(Part::Name(name.to_owned()));
        rest = &after[end + 2..];
    }
    if !rest.is_empty() {
        if rest.contains("}}") {
            return None;
        }
        out.push(Part::Text(rest.to_owned()));
    }
    Some(out)
}

/// Whether `s` is a name of a variable: letters, digits and `_`, not
/// starting with a digit.
pub fn is_name(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_of_names_split_into_parts() {
        assert_eq!(
            parts("listen {{ port }}/tcp"),
            Some(vec![
                Part::Text("listen ".into()),
                Part::Name("port".into()),
                Part::Text("/tcp".into()),
            ])
        );
        assert_eq!(parts("{{a}}{{ b }}").map(|p| p.len()), Some(2));
        for other in ["{{ a | upper }}", "{% if a %}x{% endif %}", "{{ a", "a }}"] {
            assert_eq!(parts(other), None, "{other}");
        }
    }

    #[test]
    fn plain_scalars_resolve_as_yaml_1_1() {
        let rows: [(&str, Scalar); 12] = [
            ("yes", Scalar::Bool(true)),
            ("Off", Scalar::Bool(false)),
            ("0644", Scalar::Int(0o644)),
            ("644", Scalar::Int(644)),
            ("0x1F", Scalar::Int(31)),
            ("-12", Scalar::Int(-12)),
            ("1.5", Scalar::Float("1.5".into())),
            ("1.2.3", Scalar::Str("1.2.3".into())),
            ("~", Scalar::Null),
            ("0.1e+3", Scalar::Float("0.1e+3".into())),
            ("09", Scalar::Str("09".into())),
            ("{{ x }}", Scalar::Template("{{ x }}".into())),
        ];
        for (text, want) in rows {
            assert_eq!(plain(text), want, "{text}");
        }
    }

    #[test]
    fn a_single_name_is_found() {
        assert_eq!(single_name("{{ packages }}"), Some("packages"));
        assert_eq!(single_name(" {{x}} "), Some("x"));
        assert_eq!(single_name("{{ a.b }}"), None);
        assert_eq!(single_name("{{ a }} {{ b }}"), None);
    }
}
