//! The arguments of a module call: a mapping of YAML, or the free form
//! `key=value ...` of Ansible, with the line of each value.

use crate::typed::Part;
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
        /// The text that Ansible uses for a value that is no template.
        text: Option<String>,
    },
    /// A list.
    List(Vec<Arg>),
    /// A mapping, in its order.
    Map(Vec<(Key, Arg)>),
}

/// A key of a mapping.
#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    /// Its text.
    pub text: String,
    /// The key is a string. Another key, such as a number, is not equal to
    /// its text in Python.
    pub string: bool,
}

impl Arg {
    fn new(value: Scalar, raw: &str) -> Arg {
        Arg::Scalar {
            text: value.text(),
            value,
            raw: raw.to_owned(),
        }
    }

    /// The argument of a value that is no string.
    pub fn plain(value: Scalar) -> Arg {
        let raw = value.text().unwrap_or_default();
        Arg::new(value, &raw)
    }

    /// The argument of a YAML node.
    pub fn of(node: &Node) -> Arg {
        match &node.kind {
            Kind::Scalar(s) => Arg::new(value::scalar(node).unwrap_or(Scalar::Null), &s.text),
            Kind::Seq(items) => Arg::List(items.iter().map(Arg::of).collect()),
            Kind::Map(entries) => Arg::Map(
                entries
                    .iter()
                    .map(|(k, v)| {
                        let key = value::scalar(k);
                        let string = matches!(key, Some(Scalar::Str(_)));
                        let raw = || k.text().unwrap_or_default().to_owned();
                        let text = key.and_then(|k| k.text()).unwrap_or_else(raw);
                        (Key { text, string }, Arg::of(v))
                    })
                    .collect(),
            ),
        }
    }

    /// The argument of a string that Ansible does not resolve as YAML, such
    /// as a value of the form `key=value`: a template if it has a part of
    /// Jinja2.
    pub fn string(raw: &str) -> Arg {
        Arg::new(value::text(raw), raw)
    }

    /// The argument with a part of its text left out or added. A text that
    /// Ansible takes as it is, such as one under `!unsafe`, stays one, also
    /// with braces in it.
    #[must_use]
    pub fn reshaped(self, change: impl Fn(&str) -> String) -> Arg {
        match &self {
            Arg::Scalar {
                value: Scalar::Str(text),
                raw,
                ..
            } => Arg::new(Scalar::Str(change(text)), &change(raw)),
            Arg::Scalar { raw, .. } => Arg::string(&change(raw)),
            _ => self,
        }
    }

    /// The scalar, if the argument is one.
    pub fn scalar(&self) -> Option<&Scalar> {
        match self {
            Arg::Scalar { value, .. } => Some(value),
            _ => None,
        }
    }

    /// The text of a scalar in the file.
    pub fn raw(&self) -> Option<&str> {
        match self {
            Arg::Scalar { raw, .. } => Some(raw),
            _ => None,
        }
    }

    /// The text of a scalar that is no template, as Ansible writes it:
    /// `True` for `yes` and `420` for `0644`.
    pub fn literal_text(&self) -> Option<&str> {
        match self {
            Arg::Scalar { text, .. } => text.as_deref(),
            _ => None,
        }
    }

    /// What Ansible's `type_debug` returns for plain YAML data. Do not
    /// replace a template or a value under a vault with a constant.
    pub fn yaml_type(&self) -> Option<&'static str> {
        match self {
            Arg::List(items) if items.iter().all(|v| v.yaml_type().is_some()) => Some("list"),
            Arg::Map(items) if items.iter().all(|(_, v)| v.yaml_type().is_some()) => Some("dict"),
            Arg::Scalar { value, .. } => match value {
                Scalar::Str(_) => Some("str"),
                Scalar::Int(_) => Some("int"),
                Scalar::Bool(_) => Some("bool"),
                Scalar::Float(_) => Some("float"),
                Scalar::Null => Some("NoneType"),
                _ => None,
            },
            _ => None,
        }
    }
}

/// How a module reads a string in the place of its arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// Only `key=value` words.
    Pairs,
    /// A command line with options such as `chdir=/src`.
    Command,
    /// A script of a shell with the same options.
    Script,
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
    /// The table of permissions when `mode` reads a string field of literal items.
    pub mode_table: Option<String>,
    used: Vec<bool>,
}

impl Args {
    /// The arguments of a module key whose value is `node`.
    pub fn of(module: &str, node: &Node, form: Form) -> Result<Args, String> {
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
                let (pairs, rest) = split_kv(&s.text, form)?;
                entries = pairs
                    .into_iter()
                    .map(|(k, v)| (k, Arg::string(&v)))
                    .collect();
                if !rest.trim().is_empty() {
                    if form == Form::Pairs {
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
            mode_table: None,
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
/// a value loses one pair of quotes around it. In a command and a script,
/// only the words whose key is an option are taken, and the rest of the text
/// stays as it was written, without a backslash that stands alone. A script
/// keeps the one at the end of a line, which the shell reads.
fn split_kv(text: &str, form: Form) -> Result<(Vec<(String, String)>, String), String> {
    let mut pairs = Vec::new();
    let mut rest = String::new();
    let mut last = 0;
    for (start, end) in words(text)? {
        // Ansible reads the escapes of a word before it looks for quotes.
        let word = escapes(&text[start..end]);
        let pair = word.split_once('=').filter(|(k, _)| value::is_name(k));
        match pair {
            Some((k, v)) if form == Form::Pairs || FREE_OPTIONS.contains(&k) => {
                rest.push_str(&text[last..start]);
                last = end;
                pairs.push((k.to_owned(), unquote(v.trim()).to_owned()));
            }
            None if &text[start..end] == "\\"
                && !(form == Form::Script && text[end..].starts_with('\n')) =>
            {
                rest.push_str(&text[last..start]);
                last = end;
            }
            _ => {}
        }
    }
    rest.push_str(&text[last..]);
    Ok((pairs, rest.trim().to_owned()))
}

/// The spans of the words of `text`. A quote after a backslash neither opens
/// nor closes a quoted part, whatever stands before the backslash.
fn words(text: &str) -> Result<Vec<(usize, usize)>, String> {
    let bytes = text.as_bytes();
    let space = |b: u8| b == b' ' || b == b'\n';
    let mut spans = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && space(bytes[i]) {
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
            let escaped = i > start && bytes[i - 1] == b'\\';
            match quote {
                Some(q) if b == q && !escaped => quote = None,
                Some(_) => {}
                None if matches!(b, b'"' | b'\'') && !escaped => quote = Some(b),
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
                None if braces == 0 && space(b) => break,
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

/// The escapes of a string of Python that Ansible reads in a word of the
/// form `key=value`: `\n`, `\t`, `\\`, `\"`, `\x41`, `\u00e4` and the like.
/// Any other backslash stays.
fn escapes(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    let mut rest = word;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let next = rest.chars().next();
        let single = match next {
            Some(c @ ('\\' | '\'' | '"')) => Some(c),
            Some('a') => Some('\u{7}'),
            Some('b') => Some('\u{8}'),
            Some('f') => Some('\u{c}'),
            Some('n') => Some('\n'),
            Some('r') => Some('\r'),
            Some('t') => Some('\t'),
            Some('v') => Some('\u{b}'),
            _ => None,
        };
        let long = |size: usize| {
            let digits = rest.get(1..1 + size)?;
            let number = u32::from_str_radix(digits, 16).ok()?;
            Some((char::from_u32(number)?, 1 + size))
        };
        let found = match next {
            _ if single.is_some() => single.map(|c| (c, 1)),
            Some('x') => long(2),
            Some('u') => long(4),
            Some('U') => long(8),
            _ => None,
        };
        match found {
            Some((c, size)) => {
                out.push(c);
                rest = &rest[size..];
            }
            None => out.push('\\'),
        }
    }
    out.push_str(rest);
    out
}

/// The text without the pair of quotes around it.
fn unquote(v: &str) -> &str {
    let quoted = v.len() > 1
        && v.starts_with(['"', '\''])
        && v.as_bytes()[0] == v.as_bytes()[v.len() - 1]
        && v.as_bytes()[v.len() - 2] != b'\\';
    if quoted { &v[1..v.len() - 1] } else { v }
}

/// Splits a command line as the module `command` does: words between
/// white space, with quotes of the POSIX shell. An insertion stays in its
/// word, whatever its value holds. `None` if a quote is open.
pub fn shell_words(line: &[Part]) -> Option<Vec<Vec<Part>>> {
    enum Piece<'a> {
        Char(char),
        Insert(&'a Part),
    }
    let mut pieces = line.iter().flat_map(|part| match part {
        Part::Text(t) => t.chars().map(Piece::Char).collect::<Vec<_>>(),
        part => vec![Piece::Insert(part)],
    });
    let mut words = Vec::new();
    let mut word: Option<Vec<Part>> = None;
    let push = |word: &mut Option<Vec<Part>>, piece: Piece<'_>| {
        let parts = word.get_or_insert_default();
        match (piece, parts.last_mut()) {
            (Piece::Char(c), Some(Part::Text(t))) => t.push(c),
            (Piece::Char(c), _) => parts.push(Part::Text(c.into())),
            (Piece::Insert(p), _) => parts.push(p.clone()),
        }
    };
    while let Some(piece) = pieces.next() {
        match piece {
            Piece::Char('\'') => {
                word.get_or_insert_default();
                loop {
                    match pieces.next()? {
                        Piece::Char('\'') => break,
                        p => push(&mut word, p),
                    }
                }
            }
            Piece::Char('"') => {
                word.get_or_insert_default();
                loop {
                    match pieces.next()? {
                        Piece::Char('"') => break,
                        // Python's shlex takes the backslash away only
                        // before these two.
                        Piece::Char('\\') => match pieces.next()? {
                            p @ Piece::Char('"' | '\\') => push(&mut word, p),
                            p => {
                                push(&mut word, Piece::Char('\\'));
                                push(&mut word, p);
                            }
                        },
                        p => push(&mut word, p),
                    }
                }
            }
            Piece::Char('\\') => push(&mut word, pieces.next()?),
            Piece::Char(' ' | '\t' | '\r' | '\n') => words.extend(word.take()),
            p => push(&mut word, p),
        }
    }
    words.extend(word);
    Some(words)
}

/// The words of a command line without insertions.
pub fn plain_words(line: &str) -> Option<Vec<String>> {
    let words = shell_words(&[Part::Text(line.to_owned())])?;
    let text = |word: Vec<Part>| {
        word.into_iter()
            .filter_map(|p| match p {
                Part::Text(t) => Some(t),
                _ => None,
            })
            .collect()
    };
    Some(words.into_iter().map(text).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_free_form_keeps_the_command() {
        let (pairs, rest) = split_kv(
            "make install chdir=/src creates=/usr/bin/app",
            Form::Command,
        )
        .unwrap();
        assert_eq!(rest, "make install");
        assert_eq!(
            pairs,
            [
                ("chdir".to_owned(), "/src".to_owned()),
                ("creates".to_owned(), "/usr/bin/app".to_owned())
            ]
        );
        let (pairs, rest) = split_kv("dd if=/dev/zero of=/tmp/x", Form::Command).unwrap();
        assert!(pairs.is_empty());
        assert_eq!(rest, "dd if=/dev/zero of=/tmp/x");
        let long = "make \\\n  install";
        let (_, rest) = split_kv(long, Form::Command).unwrap();
        assert_eq!(plain_words(&rest).unwrap(), ["make", "install"]);
        assert_eq!(split_kv(long, Form::Script).unwrap().1, long);
    }

    #[test]
    fn key_value_words_lose_their_quotes() {
        let (pairs, rest) = split_kv(
            "name=nginx state=present msg='a b' x=\"{{ y }}\"",
            Form::Pairs,
        )
        .unwrap();
        assert_eq!(rest, "");
        assert_eq!(pairs[2], ("msg".to_owned(), "a b".to_owned()));
        assert_eq!(pairs[3], ("x".to_owned(), "{{ y }}".to_owned()));
        assert!(split_kv("msg='open", Form::Pairs).is_err());
    }

    #[test]
    fn escapes_are_read_before_the_quotes() {
        let rows = [
            (r#"msg="a\nb""#, "a\nb"),
            (r#"msg='a\tb'"#, "a\tb"),
            (r#"msg="say \"hi\"""#, "say \"hi\""),
            (r"msg='it\'s'", "it's"),
            (r"msg=C:\\dir\q", r"C:\dir\q"),
            (r"msg=\x41\u00e4\U0001F600\x4", "Aä😀\\x4"),
            ("msg=null", "null"),
            ("msg=\"open", "\"open"),
        ];
        for (text, want) in &rows[..7] {
            let (pairs, _) = split_kv(text, Form::Pairs).unwrap();
            assert_eq!(pairs[0].1, *want, "{text}");
        }
        assert!(split_kv(rows[7].0, Form::Pairs).is_err());
    }

    #[test]
    fn a_quote_after_a_backslash_opens_nothing() {
        let (pairs, rest) = split_kv(r"/bin/echo don\'t chdir=/src", Form::Command).unwrap();
        assert_eq!(rest, r"/bin/echo don\'t");
        assert_eq!(pairs, [("chdir".to_owned(), "/src".to_owned())]);
        assert_eq!(plain_words(&rest).unwrap(), ["/bin/echo", "don't"]);
    }

    #[test]
    fn shell_words_follow_posix_quotes() {
        assert_eq!(
            plain_words(r#"grep -c '^root:' "/etc/pass wd" a\ b '' "\$x""#).unwrap(),
            ["grep", "-c", "^root:", "/etc/pass wd", "a b", "", r"\$x"]
        );
        assert!(plain_words("echo 'open").is_none());
        assert!(plain_words("echo \\").is_none());
        let words_of = |c: &str| Part::Words(c.into());
        let line = [
            Part::Text("run '".into()),
            words_of("a"),
            Part::Text(" b' x".into()),
            words_of("c"),
        ];
        let words = shell_words(&line).unwrap();
        assert_eq!(words.len(), 3);
        assert_eq!(words[1], [words_of("a"), Part::Text(" b".into())]);
        assert_eq!(words[2], [Part::Text("x".into()), words_of("c")]);
    }
}
