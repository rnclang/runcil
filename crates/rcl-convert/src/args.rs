//! The arguments of a module call: a mapping of YAML, or the free form
//! `key=value ...` of Ansible, with the line of each value.

use crate::value::{self, Scalar};
use crate::yaml::{Kind, Node};

/// A value of an argument.
#[derive(Debug, Clone, PartialEq)]
pub enum Arg {
    /// A scalar: what it means, and its text as written.
    Scalar {
        /// What the scalar means to Ansible.
        value: Scalar,
        /// The text as written, after the escapes of YAML.
        raw: String,
    },
    /// A list.
    List(Vec<Arg>),
    /// A mapping, in its order.
    Map(Vec<(String, Arg)>),
}

impl Arg {
    /// The argument of a YAML node.
    pub fn of(node: &Node) -> Arg {
        match &node.kind {
            Kind::Scalar(s) => Arg::Scalar {
                value: value::scalar(node).unwrap_or(Scalar::Null),
                raw: s.text.clone(),
            },
            Kind::Seq(items) => Arg::List(items.iter().map(Arg::of).collect()),
            Kind::Map(entries) => Arg::Map(
                entries
                    .iter()
                    .map(|(k, v)| (k.text().unwrap_or_default().to_owned(), Arg::of(v)))
                    .collect(),
            ),
        }
    }

    /// The argument of a value of the free form: a string that Ansible
    /// reads as YAML would read a plain scalar.
    pub fn text(raw: &str) -> Arg {
        Arg::Scalar {
            value: value::plain(raw),
            raw: raw.to_owned(),
        }
    }

    /// The argument of a string that Ansible does not resolve as YAML, such
    /// as a word of a command: a template if it has a part of Jinja2.
    pub fn string(raw: &str) -> Arg {
        Arg::Scalar {
            value: value::text(raw),
            raw: raw.to_owned(),
        }
    }

    /// The scalar, if the argument is one.
    pub fn scalar(&self) -> Option<&Scalar> {
        match self {
            Arg::Scalar { value, .. } => Some(value),
            _ => None,
        }
    }

    /// The text of a scalar that is a string without a template, or the
    /// text as written of a plain scalar of another type.
    pub fn literal_text(&self) -> Option<&str> {
        match self {
            Arg::Scalar {
                value: Scalar::Template(_) | Scalar::Vault | Scalar::Null,
                ..
            } => None,
            Arg::Scalar { raw, .. } => Some(raw),
            _ => None,
        }
    }
}

/// The arguments of a call, with the keys that the mapping has used.
#[derive(Debug, Clone)]
pub struct Args {
    /// The module, for messages.
    pub module: String,
    /// The entries.
    pub entries: Vec<(String, Arg)>,
    /// The free text of `command` and `shell`, without its options.
    pub free: Option<String>,
    used: Vec<bool>,
}

impl Args {
    /// The arguments of a module key whose value is `node`. `free` says
    /// whether the module takes a free form, such as `command`.
    pub fn of(module: &str, node: &Node, free: bool) -> Result<Args, String> {
        let mut entries = Vec::new();
        let mut text = None;
        match &node.kind {
            Kind::Map(list) => {
                for (k, v) in list {
                    entries.push((k.text().unwrap_or_default().to_owned(), Arg::of(v)));
                }
            }
            Kind::Scalar(_) if node.is_null() => {}
            Kind::Scalar(s) if s.tag.is_some() => {
                return Err(format!(
                    "the arguments of {module} under a tag are not converted: write them as a mapping"
                ));
            }
            Kind::Scalar(s) => {
                let (pairs, rest) = split_kv(&s.text, free)?;
                entries = pairs.into_iter().map(|(k, v)| (k, Arg::text(&v))).collect();
                if !rest.trim().is_empty() {
                    if !free {
                        return Err(format!(
                            "the arguments of {module} are not in the form key=value"
                        ));
                    }
                    text = Some(rest);
                }
            }
            Kind::Seq(_) => {
                return Err(format!("the arguments of {module} are a list"));
            }
        }
        let used = vec![false; entries.len()];
        Ok(Args {
            module: module.to_owned(),
            entries,
            free: text,
            used,
        })
    }

    /// Adds the entries of the keyword `args` of the task.
    pub fn extend(&mut self, node: &Node) -> Result<(), String> {
        let Kind::Map(list) = &node.kind else {
            return Err("the keyword args is not a mapping".to_owned());
        };
        for (k, v) in list {
            let key = k.text().unwrap_or_default().to_owned();
            if self.entries.iter().any(|(e, _)| *e == key) {
                return Err(format!("the argument {key} is given twice"));
            }
            self.entries.push((key, Arg::of(v)));
            self.used.push(false);
        }
        Ok(())
    }

    /// The value of the first of `names` that the call has, marked as used.
    pub fn get(&mut self, names: &[&str]) -> Option<Arg> {
        for name in names {
            if let Some(i) = self.entries.iter().position(|(k, _)| k == name) {
                self.used[i] = true;
                return Some(self.entries[i].1.clone());
            }
        }
        None
    }

    /// Whether the call has one of `names`, without marking it.
    pub fn has(&self, names: &[&str]) -> bool {
        self.entries
            .iter()
            .any(|(k, _)| names.contains(&k.as_str()))
    }

    /// Marks `names` as used without a meaning.
    pub fn ignore(&mut self, names: &[&str]) {
        for (i, (k, _)) in self.entries.iter().enumerate() {
            if names.contains(&k.as_str()) {
                self.used[i] = true;
            }
        }
    }

    /// An error for the first argument that no rule has used.
    pub fn finish(&self) -> Result<(), String> {
        match self
            .entries
            .iter()
            .zip(&self.used)
            .find(|(_, used)| !**used)
        {
            Some(((key, _), _)) => Err(format!(
                "the option {key} of {} is not converted",
                self.module
            )),
            None => Ok(()),
        }
    }
}

/// The options that Ansible takes out of the free form of `command` and
/// `shell`.
const FREE_OPTIONS: [&str; 8] = [
    "chdir",
    "creates",
    "removes",
    "executable",
    "stdin",
    "stdin_add_newline",
    "strip_empty_ends",
    "warn",
];

/// Splits `key=value` words. Quotes and `{{ }}` keep a word together, and
/// a value loses one pair of quotes around it. With `free`, only the words
/// whose key is an option of the free form are taken, and the rest of the
/// text stays as it was written.
fn split_kv(text: &str, free: bool) -> Result<(Vec<(String, String)>, String), String> {
    let mut pairs = Vec::new();
    let mut rest = String::new();
    let mut last = 0;
    for (start, end) in words(text)? {
        let word = &text[start..end];
        let pair = word.split_once('=').filter(|(k, _)| value::is_name(k));
        match pair {
            Some((k, v)) if !free || FREE_OPTIONS.contains(&k) => {
                rest.push_str(&text[last..start]);
                last = end;
                pairs.push((k.to_owned(), unquote(v)));
            }
            _ => {}
        }
    }
    rest.push_str(&text[last..]);
    Ok((pairs, rest.trim().to_owned()))
}

/// The spans of the words of `text`.
fn words(text: &str) -> Result<Vec<(usize, usize)>, String> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i == bytes.len() {
            break;
        }
        let start = i;
        let mut quote = None;
        let mut braces = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            match quote {
                Some(q) if b == b'\\' && q == b'"' => i += 1,
                Some(q) if b == q => quote = None,
                Some(_) => {}
                None if b == b'"' || b == b'\'' => quote = Some(b),
                None if bytes[i..].starts_with(b"{{") || bytes[i..].starts_with(b"{%") => {
                    braces += 1;
                    i += 1;
                }
                None if braces > 0
                    && (bytes[i..].starts_with(b"}}") || bytes[i..].starts_with(b"%}")) =>
                {
                    braces -= 1;
                    i += 1;
                }
                None if braces == 0 && b.is_ascii_whitespace() => break,
                None => {}
            }
            i += 1;
        }
        if quote.is_some() {
            return Err("a quote of the arguments is not closed".to_owned());
        }
        spans.push((start, i.min(bytes.len())));
    }
    Ok(spans)
}

fn unquote(v: &str) -> String {
    for q in ['"', '\''] {
        if v.len() >= 2 && v.starts_with(q) && v.ends_with(q) {
            let inner = &v[1..v.len() - 1];
            return if q == '"' {
                inner.replace("\\\"", "\"").replace("\\\\", "\\")
            } else {
                inner.to_owned()
            };
        }
    }
    v.to_owned()
}

/// Splits a command line as the module `command` does: words between
/// white space, with quotes of the POSIX shell. `None` if a quote is open.
pub fn shell_words(text: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            c @ ('"' | '\\' | '$' | '`') => word.push(c),
                            '\n' => {}
                            c => {
                                word.push('\\');
                                word.push(c);
                            }
                        },
                        c => word.push(c),
                    }
                }
            }
            '\\' => {
                in_word = true;
                match chars.next() {
                    Some('\n') | None => {}
                    Some(c) => word.push(c),
                }
            }
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            c => {
                in_word = true;
                word.push(c);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_free_form_keeps_the_command() {
        let (pairs, rest) = split_kv("make install chdir=/src creates=/usr/bin/app", true).unwrap();
        assert_eq!(rest, "make install");
        assert_eq!(
            pairs,
            [
                ("chdir".to_owned(), "/src".to_owned()),
                ("creates".to_owned(), "/usr/bin/app".to_owned())
            ]
        );
        let (pairs, rest) = split_kv("dd if=/dev/zero of=/tmp/x", true).unwrap();
        assert!(pairs.is_empty());
        assert_eq!(rest, "dd if=/dev/zero of=/tmp/x");
    }

    #[test]
    fn key_value_words_lose_their_quotes() {
        let (pairs, rest) =
            split_kv("name=nginx state=present msg='a b' x=\"{{ y }}\"", false).unwrap();
        assert_eq!(rest, "");
        assert_eq!(pairs[2], ("msg".to_owned(), "a b".to_owned()));
        assert_eq!(pairs[3], ("x".to_owned(), "{{ y }}".to_owned()));
        assert!(split_kv("msg='open", false).is_err());
    }

    #[test]
    fn shell_words_follow_posix_quotes() {
        assert_eq!(
            shell_words("grep -c '^root:' \"/etc/pass wd\" a\\ b").unwrap(),
            ["grep", "-c", "^root:", "/etc/pass wd", "a b"]
        );
        assert!(shell_words("echo 'open").is_none());
    }
}
