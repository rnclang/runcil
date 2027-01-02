//! The values of the options of a module, each by the type that its place in
//! an operation of Runcil needs.

use crate::args::Arg;
use crate::play::{Play, Reason};
use crate::source::{self, Value};
use crate::typed::{Absent, Part, Ty, Typed, inserted, level, shown, text_value};
use crate::value::{Scalar, is_name};

/// The longest command that stands on the line of its step.
const LINE: usize = 100;

impl Play<'_> {
    /// A text, with its parts.
    pub fn text_of(&mut self, a: &Arg, line: usize) -> Result<Typed, Reason> {
        let t = match a {
            Arg::Scalar { text: Some(s), .. } => Typed::text(s),
            _ => self.system_text(line, |p| p.arg(a, Some(&Ty::Str), line))?,
        };
        if t.absent == Absent::Omit {
            return Err("default(omit) of this option is not converted".into());
        }
        if t.ty == Ty::Str && t.absent == Absent::Never {
            return Ok(t);
        }
        Ok(Typed {
            secret: t.secret,
            ..Typed::joined(t.into_parts()?)
        })
    }

    /// The value of an option that shows it. `t` is computed from `a`.
    pub fn open(&self, a: &Arg, t: Typed) -> Result<Typed, Reason> {
        if !t.secret {
            return Ok(t);
        }
        let reason = "a secret in this option is not converted: a run shows the option";
        Err(match a {
            Arg::Scalar { raw, .. } => self.about(raw, reason.into()),
            _ => reason.into(),
        })
    }

    /// The value of an option that is no secret.
    pub fn open_arg(&mut self, a: &Arg, want: Option<&Ty>, line: usize) -> Result<Typed, Reason> {
        let t = self.arg(a, want, line)?;
        self.open(a, t)
    }

    /// [`Play::text_of`] for an option that is no secret.
    pub(crate) fn open_text(&mut self, a: &Arg, line: usize) -> Result<Typed, Reason> {
        let t = self.text_of(a, line)?;
        self.open(a, t)
    }

    /// An expression of the type `string`.
    pub fn string(&mut self, a: &Arg, line: usize) -> Result<String, Reason> {
        self.open_text(a, line).map(|t| t.code)
    }

    /// An expression of the type `string` for an option that Runcil protects,
    /// such as a password.
    pub fn protected(&mut self, a: &Arg, line: usize) -> Result<String, Reason> {
        self.text_of(a, line).map(|t| t.code)
    }

    /// The content of a file, which can be a secret: a block literal for a
    /// text of several lines.
    pub fn content(&mut self, a: &Arg, line: usize) -> Result<Value, Reason> {
        self.text_of(a, line).map(literal)
    }

    /// The text of a block in a file, like [`Play::content`] without secrets.
    pub fn text(&mut self, a: &Arg, line: usize) -> Result<Value, Reason> {
        self.open_text(a, line).map(literal)
    }

    /// The value of an option that is left out where `default(omit)` says so,
    /// with the function for a value that is always there.
    pub fn optional(
        &mut self,
        a: &Arg,
        want: &Ty,
        line: usize,
        value: fn(&mut Self, &Arg, usize) -> Result<String, Reason>,
    ) -> Result<String, Reason> {
        match self.left_out(a, want, line)? {
            Some(t) => self.open(a, t).map(|t| t.code),
            None => value(self, a, line),
        }
    }

    /// The parts of the text of an option, with `usual` where the task or
    /// `default(omit)` leaves it out.
    pub fn parts_or(
        &mut self,
        a: Option<&Arg>,
        usual: &str,
        line: usize,
    ) -> Result<Vec<Part>, Reason> {
        let Some(a) = a else {
            return Ok(vec![Part::Text(usual.to_owned())]);
        };
        let t = match a {
            Arg::Scalar { text: Some(s), .. } => Typed::text(s),
            _ => self.open_arg(a, Some(&Ty::Str), line)?,
        };
        if t.absent != Absent::Omit {
            return t.into_parts();
        }
        if t.code == "null" {
            return Ok(vec![Part::Text(usual.to_owned())]);
        }
        let usual = source::string(usual);
        let code = if t.ty == Ty::Str {
            format!("{} ?? {usual}", t.at(level::OR))
        } else {
            let there = Typed::joined(t.clone().there());
            format!(
                "{} if {} has value else {usual}",
                there.code,
                t.at(level::SUM)
            )
        };
        Typed::new(code, Ty::Str, level::IF).into_parts()
    }

    /// The value of an option with `default(omit)`, and `None` for another.
    pub fn left_out(&mut self, a: &Arg, want: &Ty, line: usize) -> Result<Option<Typed>, Reason> {
        let Some(Scalar::Template(_)) = a.scalar() else {
            return Ok(None);
        };
        let t = self.arg(a, Some(want), line)?;
        if t.absent != Absent::Omit {
            return Ok(None);
        }
        if t.ty == Ty::Str && *want == Ty::strings() {
            // A module reads a text as names with commas between them.
            let code = format!(
                "[trim(g) for g in split({}, \",\") when trim(g) != \"\"] if {} has value else null",
                t.code,
                t.at(level::SUM)
            );
            return Ok(Some(Typed {
                ty: want.clone(),
                code,
                level: level::ELSE,
                ..t
            }));
        }
        // No element of the loop has the field.
        if t.ty == Ty::Empty {
            return Ok(Some(Typed {
                ty: want.clone(),
                ..t
            }));
        }
        if t.ty != *want {
            return Err("default(omit) of a value with another type is not converted".into());
        }
        Ok(Some(t))
    }

    /// The path of a file or a directory. Ansible puts the home directory in
    /// for `~` and the environment for `$NAME`, and reads a relative path
    /// from the directory where the module runs.
    pub fn path(&mut self, a: &Arg, line: usize) -> Result<String, Reason> {
        let t = self.open_text(a, line)?;
        for text in shown_texts(&t) {
            if let Some(reason) = expanded(&text) {
                return Err(format!(
                    "the path {} is not converted: {reason}",
                    printed(&text)
                ));
            }
            if !text.starts_with(['/', '\0']) && !text.is_empty() {
                return Err(format!(
                    "the relative path {} is not converted: write the whole path",
                    printed(&text)
                ));
            }
        }
        Ok(t.code)
    }

    /// What a link points to. A relative path stays as it is.
    pub fn link_target(&mut self, a: &Arg, line: usize) -> Result<String, Reason> {
        let t = self.open_text(a, line)?;
        if let Some(reason) = shown_texts(&t).iter().find_map(|text| expanded(text)) {
            return Err(format!("the source of the link is not converted: {reason}"));
        }
        Ok(t.code)
    }

    /// The path of `creates` or `removes`, which is a pattern in Ansible.
    pub fn plain_path(&mut self, a: &Arg, line: usize) -> Result<String, Reason> {
        let t = self.text_of(a, line)?;
        let texts = shown_texts(&t);
        if let Some(text) = texts.iter().find(|t| t.contains(['*', '?', '['])) {
            return Err(format!(
                "the pattern {} is not converted: name one file, or test the pattern in a script of sh",
                printed(text)
            ));
        }
        self.path(a, line)
    }

    /// An expression of the type `bool` for an option of a module.
    pub fn boolean(&mut self, a: &Arg, line: usize) -> Result<String, Reason> {
        Ok(self.bool_value(a, line)?.code)
    }

    /// Keep the precedence and negation when the option guards just one step.
    pub fn bool_value(&mut self, a: &Arg, line: usize) -> Result<Typed, Reason> {
        let t = self.open_arg(a, Some(&Ty::Bool), line)?.present()?;
        match (&t.ty, &t.known) {
            (Ty::Bool, _) => Ok(t),
            (Ty::Int, _) if t.code == "1" => Ok(Typed::bool(true)),
            (Ty::Int, _) if t.code == "0" => Ok(Typed::bool(false)),
            (Ty::Str, Some(s)) => match s.to_ascii_lowercase().as_str() {
                "yes" | "true" | "on" | "1" | "y" => Ok(Typed::bool(true)),
                "no" | "false" | "off" | "0" | "n" => Ok(Typed::bool(false)),
                _ => Err(format!("{s:?} is not a Boolean")),
            },
            _ => Err("a Boolean is expected".into()),
        }
    }

    /// An expression of the type `int`.
    pub fn int(&mut self, a: &Arg, line: usize) -> Result<String, Reason> {
        let t = self.open_arg(a, Some(&Ty::Int), line)?.present()?;
        match (&t.ty, &t.known) {
            (Ty::Int | Ty::Major, _) => Ok(t.code),
            (Ty::Str, Some(s)) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => {
                let digits = s.trim_start_matches('0');
                Ok(if digits.is_empty() { "0" } else { digits }.to_owned())
            }
            (Ty::Str, None) => Ok(format!("parse[int]({})", t.code)),
            _ => Err("an integer is expected".into()),
        }
    }

    /// A file mode as an integer, an octal string or a complete assignment.
    pub fn mode(&mut self, a: &Arg, line: usize) -> Result<String, Reason> {
        if let Arg::Scalar {
            value: Scalar::Int(n),
            raw,
            ..
        } = a
        {
            if !(0..=0o7777).contains(n) {
                return Err(format!("the mode {raw} is outside 0o0 to 0o7777"));
            }
            // YAML gives the module an integer. Reinterpreting the digits
            // as octal would change the permissions (400 means 0o620).
            let digits = raw.trim_start_matches('+');
            let octal =
                digits.starts_with('0') && !digits.starts_with("0x") && !digits.starts_with("0b");
            if !octal && *n != 0 {
                if *n > 0o777 {
                    return Err(format!(
                        "numeric mode {raw} means 0o{n:o} and includes special bits. Give those bits explicitly in octal"
                    ));
                }
                self.note(line, format!("numeric mode {raw} means 0o{n:o}"));
            }
            return Ok(format!("0o{n:o}"));
        }
        let t = self.open_arg(a, Some(&Ty::Int), line)?.present()?;
        match (&t.ty, &t.known) {
            // The name of a value of the play, or a parameter.
            (Ty::Int, _) => Ok(t.code),
            (Ty::Str, Some(s)) => Ok(format!("0o{:o}", text_mode(s)?)),
            _ => Err(
                "a mode that a text gives is not converted: declare it as an int, such as 0o644"
                    .into(),
            ),
        }
    }

    /// An expression of the type `list[string]`. A string with commas is a
    /// list where `commas` says so, as the package modules read it.
    pub fn list(&mut self, a: &Arg, line: usize, commas: bool) -> Result<String, Reason> {
        if let Arg::List(items) = a {
            let mut parts = Vec::new();
            for item in items {
                parts.push(self.string(item, line)?);
            }
            return Ok(format!("[{}]", parts.join(", ")));
        }
        let t = self.open_arg(a, Some(&Ty::strings()), line)?.present()?;
        if t.ty == Ty::strings() || t.ty == Ty::Empty {
            return Ok(t.code);
        }
        if let Some(s) = &t.known
            && t.parts.is_some()
            && commas
            && (s.is_empty() || s.contains(','))
        {
            let parts: Vec<String> = s
                .split(',')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(source::string)
                .collect();
            return Ok(format!("[{}]", parts.join(", ")));
        }
        Ok(format!("[{}]", Typed::joined(t.into_parts()?).code))
    }

    /// The condition of `when`, `failed_when`, `changed_when` or `until`.
    pub fn cond(&mut self, a: &Arg, line: usize) -> Result<Typed, Reason> {
        self.condition(a, line)
    }

    /// The words of a command as a command line, or as a list where a word
    /// has characters that the line would have to escape.
    pub fn command(&mut self, words: &[Vec<Part>]) -> Result<Value, Reason> {
        for word in words {
            let text = shown(word);
            if let Some(reason) = expanded(&text) {
                return Err(format!(
                    "the word {} of the command is not converted: {reason}, or write the command as a script of sh",
                    printed(&text)
                ));
            }
        }
        let line: Option<Vec<String>> = words.iter().map(|w| line_word(w)).collect();
        if let Some(line) = line {
            let inserts = words.iter().flatten().any(|p| !matches!(p, Part::Text(_)));
            let length = line.iter().map(|w| w.len() + 1).sum::<usize>();
            if length > LINE && words.len() > 2 {
                return Ok(Value::Folded(wrapped(&line), inserts));
            }
            return Ok(Value::Expr(format!("\"{}\"", line.join(" "))));
        }
        let mut codes = Vec::new();
        for word in words {
            if word.iter().any(|p| matches!(p, Part::Words(_))) {
                return Err("a list that is joined with spaces is converted only where the other words of the command need no quotes".into());
            }
            codes.push(Typed::joined(word.clone()).code);
        }
        let long = codes.iter().map(|c| c.len() + 2).sum::<usize>() > LINE;
        Ok(Value::Expr(if long {
            format!("[\n{},\n]", codes.join(",\n"))
        } else {
            format!("[{}]", codes.join(", "))
        }))
    }
}

/// The mode of one string, also used for each field of a literal list.
fn text_mode(s: &str) -> Result<i64, Reason> {
    if !s.is_empty() && s.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
        return i64::from_str_radix(s, 8).map_err(|_| format!("the mode {s} is too large"));
    }
    symbolic_mode(s)
        .map(i64::from)
        .ok_or_else(|| format!("the mode {s:?} is not converted"))
}

/// Only the mode reads the number. A path or template that reads the
/// same field still gets the original string.
pub(crate) fn mode_table(
    module: &str,
    modes: impl IntoIterator<Item = String>,
) -> Result<String, Reason> {
    let mut entries = Vec::new();
    for mode in modes {
        let n = field_mode(module, &mode, "loop")?;
        entries.push(format!("{}: 0o{n:o}", source::string(&mode)));
    }
    Ok(format!("(map[int] {{{}}})", entries.join(", ")))
}

/// A record or loop field supplies text to other options, but the
/// permission must be exact and allow a later run to read the file.
pub(crate) fn field_mode(module: &str, mode: &str, source: &str) -> Result<i64, Reason> {
    let n = text_mode(mode)?;
    if n > 0o7777 {
        return Err(format!(
            "the mode {mode} in the {source} is outside 0o0 to 0o7777"
        ));
    }
    if module != "directory" && n > 0o777 {
        return Err(format!(
            "a mode with special bits in a {source} is not converted"
        ));
    }
    if matches!(module, "copy" | "template") && n & 0o400 == 0 {
        return Err(format!(
            "a mode in the {source} gives the owner no read permission: the next run may fail to read the file"
        ));
    }
    Ok(n)
}

/// Only explicit assignments to all three classes give one mode without
/// reading the old permissions, the file type or the process mask.
fn symbolic_mode(text: &str) -> Option<u16> {
    let mut assigned = 0;
    let mut mode = 0;
    for clause in text.split(',') {
        let (classes, permissions) = clause.split_once('=')?;
        if classes.is_empty() {
            return None;
        }
        let mut bits = 0;
        for permission in permissions.bytes() {
            bits |= match permission {
                b'r' => 4,
                b'w' => 2,
                b'x' => 1,
                _ => return None,
            };
        }
        for class in classes.bytes() {
            let mask = match class {
                b'u' => 0o700,
                b'g' => 0o070,
                b'o' => 0o007,
                b'a' => 0o777,
                _ => return None,
            };
            if assigned & mask != 0 {
                return None;
            }
            assigned |= mask;
            mode |= (bits * 0o111) & mask;
        }
    }
    (assigned == 0o777).then_some(mode)
}

/// A value for text: a block literal for a text of several lines.
fn literal(t: Typed) -> Value {
    match &t.parts {
        Some(parts) => text_value(parts),
        None => Value::Expr(t.code),
    }
}

/// A word in the text of a command line inside a literal in double quotes,
/// or `None` if it needs an escape there.
fn line_word(word: &[Part]) -> Option<String> {
    let mut quote = word.is_empty();
    let mut out = Vec::new();
    for part in word {
        match part {
            Part::Text(t) => {
                if t.contains(['$', '\\', '"', '\n', '\'']) || t.chars().any(char::is_control) {
                    return None;
                }
                quote |= t.contains(|c: char| c.is_whitespace() || "|&;<>()`".contains(c));
            }
            // An insertion of a list is a word by itself.
            Part::Words(_) if word.len() > 1 => return None,
            Part::Words(_) => {}
            Part::Code(c) if c.code.contains('\n') => return None,
            Part::Code(_) => {}
        }
        out.push(part.clone());
    }
    let text = inserted(&out, str::to_owned);
    Some(if quote { format!("'{text}'") } else { text })
}

/// The words of a long command on lines of at most 80 characters.
fn wrapped(words: &[String]) -> String {
    let mut out = String::new();
    let mut column = 0;
    for word in words {
        if column > 0 && column + 1 + word.len() > 80 {
            out.push('\n');
            column = 0;
        } else if column > 0 {
            out.push(' ');
            column += 1;
        }
        out.push_str(word);
        column += word.len();
    }
    out
}

/// The texts of a value that the input gives, with U+0000 in the place of
/// what it does not give. A value with several parts has each text of a part
/// in its place, one part at a time.
pub(crate) fn shown_texts(t: &Typed) -> Vec<String> {
    if let Some(known) = &t.known {
        return vec![known.clone()];
    }
    let Some(parts) = &t.parts else {
        let mut texts = t.given.texts.clone();
        if texts.is_empty() || !t.given.all {
            texts.push("\0".into());
        }
        return texts;
    };
    let mut out = vec![shown(parts)];
    for (i, part) in parts.iter().enumerate() {
        if let Part::Code(c) = part {
            for text in &c.given.texts {
                let mut parts = parts.clone();
                parts[i] = Part::Text(text.clone());
                out.push(shown(&parts));
            }
        }
    }
    out
}

/// The text of [`shown_texts`] for a message: an ellipsis, U+2026, stands for what
/// the input does not give.
fn printed(text: &str) -> String {
    text.replace('\0', "\u{2026}")
}

/// Why the text of a path or of a word of a command is not converted: Ansible
/// puts a home directory in for `~` at its start, and the value of a variable
/// of the environment for `$NAME`.
pub(crate) fn expanded(text: &str) -> Option<String> {
    if text.starts_with('~') {
        return Some(
            "Ansible puts a home directory in the place of ~; write that directory, or read it with facts.user"
                .into(),
        );
    }
    let name = text.split('$').skip(1).find_map(|rest| {
        let name = match rest.strip_prefix('{') {
            Some(braced) => braced.split_once('}')?.0,
            None => {
                let end = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '_');
                &rest[..end.unwrap_or(rest.len())]
            }
        };
        is_name(name).then_some(name)
    })?;
    Some(format!(
        "Ansible puts the variable {name} of the environment in the place of ${name}; write its value"
    ))
}

/// A condition under all of `parts`.
pub fn joined_and(parts: &[Typed]) -> Typed {
    parts
        .iter()
        .cloned()
        .reduce(crate::expr::both)
        .unwrap_or_else(|| Typed::bool(true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::typed::{Code, Given, level};

    #[test]
    fn words_are_quoted_for_a_command_line() {
        let text = |t: &str| Part::Text(t.into());
        let code = |c: &str| {
            Part::Code(Code {
                code: c.into(),
                level: level::ATOM,
                string: true,
                known: None,
                given: Given::default(),
            })
        };
        let rows = [
            (vec![text("--to")], Some("--to")),
            (vec![text("a b")], Some("'a b'")),
            (vec![text("^root:")], Some("^root:")),
            (vec![text("a|b "), code("x")], Some("'a|b $x'")),
            (vec![], Some("''")),
            (vec![code("dir"), text("/x")], Some("$dir/x")),
            (vec![text("it's")], None),
            (vec![text("root$")], None),
            (vec![Part::Words("list".into())], Some("$list")),
            (vec![text("a"), Part::Words("list".into())], None),
        ];
        for (word, want) in rows {
            assert_eq!(line_word(&word).as_deref(), want, "{word:?}");
        }
    }
}
