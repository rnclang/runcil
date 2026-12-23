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
    /// A floating point number.
    Float(f64),
    /// `yes`, `no`, `true`, `false`, `on`, `off` and their spellings.
    Bool(bool),
    /// `~`, `null` or nothing.
    Null,
    /// A string that holds `{{`, `{%` or `{#`: a template of Jinja2.
    Template(String),
    /// A value under `!vault`.
    Vault,
    /// A value that has no form in a scenario, with the reason.
    Other(String),
}

impl Scalar {
    /// The text that Ansible writes where the value stands in a string or in
    /// an option for a string: Python writes `True` for `yes` and `420` for
    /// `0644`. `None` for a value without a text of its own.
    pub fn text(&self) -> Option<String> {
        match self {
            Scalar::Str(s) => Some(s.clone()),
            Scalar::Int(n) => Some(n.to_string()),
            Scalar::Float(f) => Some(float_text(*f)),
            Scalar::Bool(b) => Some(if *b { "True" } else { "False" }.to_owned()),
            Scalar::Null | Scalar::Template(_) | Scalar::Vault | Scalar::Other(_) => None,
        }
    }
}

/// Reads a scalar node. Plain scalars resolve as YAML 1.1 does, which is
/// what Ansible uses: `yes` is a Boolean and `0644` is the octal 420. An
/// explicit tag such as `!!int` decides for a text in quotes too.
pub fn scalar(node: &Node) -> Option<Scalar> {
    let Kind::Scalar(s) = &node.kind else {
        return None;
    };
    let raw = s.text.as_str();
    let value = match s.tag.as_deref() {
        None if s.plain => plain(raw),
        // Ansible still puts values into a string under !!str.
        None | Some("!" | "!!str") => text(raw),
        Some("!vault" | "!vault-encrypted") => Scalar::Vault,
        // Ansible before 2.19 reads a string here, later versions resolve
        // the scalar: they agree on what is a string without the tag.
        Some("!unsafe") => match plain(raw) {
            Scalar::Str(_) | Scalar::Template(_) => Scalar::Str(raw.to_owned()),
            _ if s.plain => Scalar::Other(format!(
                "the value {raw} under !unsafe is not converted: write it in quotes"
            )),
            _ => Scalar::Str(raw.to_owned()),
        },
        Some("!!int") => int(raw).map_or_else(|| not_a(raw, "!!int"), |n| integer(n, raw)),
        Some("!!float") => float(raw)
            .or_else(|| raw.replace('_', "").parse().ok())
            .map_or_else(|| not_a(raw, "!!float"), Scalar::Float),
        Some("!!bool") => match raw.to_ascii_lowercase().as_str() {
            "yes" | "true" | "on" => Scalar::Bool(true),
            "no" | "false" | "off" => Scalar::Bool(false),
            _ => not_a(raw, "!!bool"),
        },
        Some("!!null") => Scalar::Null,
        Some(tag) => Scalar::Other(format!("a value under the tag {tag} is not converted")),
    };
    Some(match value {
        Scalar::Template(t) if s.quiet => Scalar::Str(t),
        v => v,
    })
}

fn not_a(raw: &str, tag: &str) -> Scalar {
    Scalar::Other(format!("{raw:?} is no value of the tag {tag}"))
}

fn integer(n: Option<i64>, raw: &str) -> Scalar {
    n.map_or_else(
        || Scalar::Other(format!("the integer {raw} is too large")),
        Scalar::Int,
    )
}

/// A string: a template if it has a part of Jinja2.
pub fn text(s: &str) -> Scalar {
    if s.contains("{{") || s.contains("{%") || s.contains("{#") {
        Scalar::Template(s.to_owned())
    } else {
        Scalar::Str(s.to_owned())
    }
}

/// The value of a plain scalar by the rules of YAML 1.1, as PyYAML has them.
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
        return integer(n, s);
    }
    if let Some(f) = float(s) {
        return Scalar::Float(f);
    }
    if is_time(s) {
        return Scalar::Other(format!(
            "the time {s} without quotes is a date of YAML 1.1, whose text Ansible writes in \
             another form: write it in quotes"
        ));
    }
    text(s)
}

/// The text without its sign, and whether the sign is a minus.
fn signed(s: &str) -> (bool, &str) {
    match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    }
}

/// Digits and `_`, with a digit first.
fn digits(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_digit())
        && s.bytes().all(|b| b.is_ascii_digit() || b == b'_')
}

/// The parts of a number in base 60, such as `1:20`: every part after the
/// first is below 60.
fn base60(s: &str) -> Option<Vec<&str>> {
    let parts: Vec<&str> = s.split(':').collect();
    let below = |p: &&str| match p.as_bytes() {
        [d] => d.is_ascii_digit(),
        [a, b] => (b'0'..=b'5').contains(a) && b.is_ascii_digit(),
        _ => false,
    };
    (parts.len() > 1 && digits(parts[0]) && parts[1..].iter().all(below)).then_some(parts)
}

/// An integer of YAML 1.1: decimal, `0b`, `0x`, octal with a leading 0, or
/// in base 60. `None` for a text that is none, and `Some(None)` for one that
/// an `int` cannot hold.
fn int(s: &str) -> Option<Option<i64>> {
    let (negative, body) = signed(s);
    let clean = body.replace('_', "");
    let of = |radix: u32, text: &str| {
        let text = if negative {
            format!("-{text}")
        } else {
            text.to_owned()
        };
        i64::from_str_radix(&text, radix).ok()
    };
    let radix = |prefix: &str, radix: u32| {
        let rest = body.strip_prefix(prefix)?;
        let ok = rest.chars().all(|c| c.is_digit(radix) || c == '_')
            && rest.chars().any(|c| c.is_digit(radix));
        ok.then(|| of(radix, &clean[prefix.len()..]))
    };
    if let Some(n) = radix("0b", 2).or_else(|| radix("0x", 16)) {
        return Some(n);
    }
    if body.len() > 1 && body.starts_with('0') {
        return radix("0", 8);
    }
    if digits(body) {
        return Some(of(10, &clean));
    }
    let parts = base60(body)?;
    let mut value = Some(0i64);
    for part in parts {
        let part: Option<i64> = part.replace('_', "").parse().ok();
        value = value
            .and_then(|v| v.checked_mul(60))
            .and_then(|v| v.checked_add(part?));
    }
    Some(value.map(|v| if negative { -v } else { v }))
}

/// A floating point number of YAML 1.1. It has a point, and its exponent
/// has a sign: `1e3` and `1.0e3` are strings.
fn float(s: &str) -> Option<f64> {
    let (negative, body) = signed(s);
    let sign = if negative { -1.0 } else { 1.0 };
    if matches!(body, ".inf" | ".Inf" | ".INF") {
        return Some(sign * f64::INFINITY);
    }
    if matches!(s, ".nan" | ".NaN" | ".NAN") {
        return Some(f64::NAN);
    }
    let (mantissa, exponent) = match body.find(['e', 'E']) {
        Some(i) => (&body[..i], &body[i + 1..]),
        None => (body, ""),
    };
    let exponent_ok = exponent.is_empty() && mantissa.len() == body.len()
        || exponent
            .strip_prefix(['-', '+'])
            .is_some_and(|e| !e.is_empty() && e.bytes().all(|b| b.is_ascii_digit()));
    let (whole, fraction) = mantissa.split_once('.')?;
    let fraction_ok = fraction.bytes().all(|b| b.is_ascii_digit() || b == b'_');
    if !exponent_ok || !fraction_ok {
        return None;
    }
    if let Some(parts) = base60(whole) {
        // An exponent does not follow a number in base 60.
        let mut value = 0.0;
        for part in parts {
            value = value * 60.0 + part.replace('_', "").parse::<f64>().ok()?;
        }
        let rest: f64 = format!("0.{}0", fraction.replace('_', "")).parse().ok()?;
        return (mantissa.len() == body.len()).then_some(sign * (value + rest));
    }
    let whole_ok = digits(whole) || (whole.is_empty() && body.len() == s.len() && digits(fraction));
    if !whole_ok {
        return None;
    }
    body.replace('_', "").parse::<f64>().ok().map(|f| sign * f)
}

/// Whether a plain scalar is a date with a time of day. A date alone keeps
/// its text.
fn is_time(s: &str) -> bool {
    let bytes = s.as_bytes();
    let Some(at) = s.find(['T', 't', ' ', '\t']) else {
        return false;
    };
    let date: Vec<&str> = s[..at].split('-').collect();
    let number = |p: &str, max: usize| {
        !p.is_empty() && p.len() <= max && p.bytes().all(|b| b.is_ascii_digit())
    };
    let date_ok = matches!(date.as_slice(), [y, m, d]
        if y.len() == 4 && number(y, 4) && number(m, 2) && number(d, 2));
    let mut skip = at + 1;
    while bytes[at] != b'T' && bytes[at] != b't' && matches!(bytes.get(skip), Some(b' ' | b'\t')) {
        skip += 1;
    }
    let time: Vec<&str> = s[skip..].splitn(3, ':').collect();
    let time_ok = matches!(time.as_slice(), [h, m, sec]
        if number(h, 2) && m.len() == 2 && number(m, 2)
            && sec.len() >= 2 && number(&sec[..2.min(sec.len())], 2)
            && sec[2..].bytes().all(|b| b.is_ascii_digit() || b"Z+-:. \t".contains(&b)));
    date_ok && time_ok
}

/// A float as Python writes it: the shortest digits, with an exponent of at
/// least two digits below 1e-4 and from 1e16 on.
fn float_text(f: f64) -> String {
    if f.is_nan() {
        return "nan".to_owned();
    }
    if f.is_infinite() {
        return if f < 0.0 { "-inf" } else { "inf" }.to_owned();
    }
    if f == 0.0 || (1e-4..1e16).contains(&f.abs()) {
        return format!("{f:?}");
    }
    let text = format!("{f:e}");
    let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let (sign, size) = match exponent.strip_prefix('-') {
        Some(size) => ('-', size),
        None => ('+', exponent),
    };
    format!("{mantissa}e{sign}{size:0>2}")
}

/// The name of a variable if `s` is exactly one Jinja2 expression that is
/// a name, such as `{{ packages }}`. White space around it belongs to the
/// string.
pub fn single_name(s: &str) -> Option<&str> {
    let inner = s.strip_prefix("{{")?.strip_suffix("}}")?.trim();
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
        let rows = [
            ("yes", Scalar::Bool(true)),
            ("Off", Scalar::Bool(false)),
            ("0644", Scalar::Int(0o644)),
            ("644", Scalar::Int(644)),
            ("0x1F", Scalar::Int(31)),
            ("-12", Scalar::Int(-12)),
            ("1.5", Scalar::Float(1.5)),
            ("1.", Scalar::Float(1.0)),
            (".5", Scalar::Float(0.5)),
            ("-.5", Scalar::Str("-.5".into())),
            ("1_000", Scalar::Int(1000)),
            ("0b11", Scalar::Int(3)),
            ("+7", Scalar::Int(7)),
            ("1:20", Scalar::Int(80)),
            ("-1:20", Scalar::Int(-80)),
            ("22:22", Scalar::Int(1342)),
            ("1:20:30", Scalar::Int(4830)),
            ("1:20.5", Scalar::Float(80.5)),
            ("8080:80", Scalar::Str("8080:80".into())),
            ("0:30", Scalar::Str("0:30".into())),
            ("01:20", Scalar::Str("01:20".into())),
            ("1e3", Scalar::Str("1e3".into())),
            ("1.0e3", Scalar::Str("1.0e3".into())),
            ("1.0e", Scalar::Str("1.0e".into())),
            ("0o644", Scalar::Str("0o644".into())),
            ("2024-01-15", Scalar::Str("2024-01-15".into())),
            ("12 monkeys", Scalar::Str("12 monkeys".into())),
            ("1.2.3", Scalar::Str("1.2.3".into())),
            ("~", Scalar::Null),
            ("0.1e+3", Scalar::Float(100.0)),
            ("09", Scalar::Str("09".into())),
            ("{{ x }}", Scalar::Template("{{ x }}".into())),
        ];
        for (text, want) in rows {
            assert_eq!(plain(text), want, "{text}");
        }
        for text in [
            "2024-01-15T10:20:30Z",
            "2024-1-5 1:20:30.5 +02:00",
            "9223372036854775808",
        ] {
            assert!(matches!(plain(text), Scalar::Other(_)), "{text}");
        }
        assert!(matches!(plain(".nan"), Scalar::Float(f) if f.is_nan()));
    }

    #[test]
    fn values_have_the_text_of_python() {
        let rows = [
            (Scalar::Bool(true), "True"),
            (Scalar::Int(420), "420"),
            (Scalar::Float(1.1), "1.1"),
            (Scalar::Float(3.0), "3.0"),
            (Scalar::Float(-2.5e-7), "-2.5e-07"),
            (Scalar::Float(1e16), "1e+16"),
            (Scalar::Float(0.0), "0.0"),
            (Scalar::Float(f64::INFINITY), "inf"),
        ];
        for (value, want) in rows {
            assert_eq!(value.text().as_deref(), Some(want));
        }
    }

    #[test]
    fn a_tag_decides_the_type() {
        let rows = [
            ("!!int \"42\"", Scalar::Int(42)),
            ("!!int '1:20'", Scalar::Int(80)),
            ("!!float 2", Scalar::Float(2.0)),
            ("!!bool 'Yes'", Scalar::Bool(true)),
            ("!!null ''", Scalar::Null),
            ("!!str 5", Scalar::Str("5".into())),
            ("! 5", Scalar::Str("5".into())),
            ("!unsafe 'a {{ b }}'", Scalar::Str("a {{ b }}".into())),
            ("!vault-encrypted x", Scalar::Vault),
        ];
        for (text, want) in rows {
            let doc = crate::yaml::parse(text).unwrap();
            assert_eq!(scalar(&doc), Some(want), "{text}");
        }
        for text in ["!!int abc", "!!binary aGk=", "!foo x", "!unsafe yes"] {
            let doc = crate::yaml::parse(text).unwrap();
            assert!(matches!(scalar(&doc), Some(Scalar::Other(_))), "{text}");
        }
    }

    #[test]
    fn a_single_name_is_found() {
        assert_eq!(single_name("{{ packages }}"), Some("packages"));
        assert_eq!(single_name("{{x}}"), Some("x"));
        assert_eq!(single_name("{{ x }}\n"), None);
        assert_eq!(single_name("{{ a.b }}"), None);
        assert_eq!(single_name("{{ a }} {{ b }}"), None);
    }
}
