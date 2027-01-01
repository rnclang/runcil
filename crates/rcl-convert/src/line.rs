//! The values in the line of `command` and in the script of `shell`. Ansible
//! puts the text of a value into the line first. Then it splits the line, or
//! gives it to the shell. An insertion of Runcil is one word, whatever its
//! value holds, so it stands only where Ansible gives one word too.
//!
//! The converter tries every text that the input gives for a value: it puts
//! the text into the line, splits it, and compares the words.

use crate::args::shell_words;
use crate::expr::unread;
use crate::jinja::{self, Expr, Piece};
use crate::options::expanded;
use crate::play::{Play, Reason};
use crate::typed::{Absent, Code, Given, Part, Ty, level, shown};

/// The reason for `"{{ x | quote }}"`. Python leaves the quotes out for a text
/// that needs none, and `quote.sh` does not.
const QUOTED: &str = "the filter quote stands between quotes, where a shell reads its quotes as a part of the text: remove the filter or the quotes around it";

/// An error if the filter `quote` gives the value `code` and the line `before`
/// it has an open quote. A single quote can be an apostrophe, so only one
/// beside the value counts.
pub(crate) fn between_quotes(before: &[Part], code: &str) -> Result<(), Reason> {
    let before = shown(before);
    let line = before.rsplit('\n').next().unwrap_or_default();
    let double = line.matches('"').count() - line.matches("\\\"").count();
    if code.contains("quote.sh(") && (double % 2 == 1 || line.ends_with('\'')) {
        return Err(QUOTED.into());
    }
    Ok(())
}

/// A value that no line has, to find the place of an insertion again.
fn mark() -> Part {
    Part::Words("\u{1}".into())
}

/// The text of [`mark`] in the words of [`texts`]. Two insertions next to each
/// other have another one between them.
const MARK_TEXT: &str = "\0\u{1}\0";

/// The lists that a line joins with spaces: the code of each one and the texts
/// of its elements.
type Lists = Vec<(String, Given)>;

/// The words that Ansible gives the program for a value.
enum Place {
    /// The value is one word, or a part of one.
    Word,
    /// It is a word for every text between two spaces.
    Spaces,
    /// It is a word for every text between white space, and none if it is
    /// empty.
    Fields,
}

impl Play<'_> {
    /// The words of the line of `command`.
    pub(crate) fn command_words(
        &mut self,
        text: &str,
        line: usize,
    ) -> Result<Vec<Vec<Part>>, Reason> {
        const OPEN: &str = "the command has an open quote";
        let (mut parts, lists) = self.line_parts(text, one_word, line)?;
        for (code, given) in lists {
            // Between two spaces, whatever the other parts of the line are.
            let alone = [Part::Text(" ".into()), mark(), Part::Text(" ".into())];
            if let Some(t) = given.texts.iter().find(|t| !one_word(&alone, 1, t)) {
                return Err(split_text(t, &format!("an element of {code}")));
            }
            if !given.all {
                self.one_word(&code, line);
            }
        }
        if let [Part::Code(c)] = parts.as_slice()
            && c.known.is_none()
            && !c.given.all
            && c.given.texts.is_empty()
        {
            return Err(format!(
                "the whole command comes from {}, whose text the input does not give: write its words as a list, such as exec [\"program\", \"argument\"]",
                c.code
            ));
        }
        for at in 0..parts.len() {
            let Part::Code(c) = &parts[at] else { continue };
            if c.known.is_some() {
                continue;
            }
            let c = c.clone();
            match place(&parts, at, &c.given.texts) {
                Some(Place::Word) if c.given.all => {}
                Some(Place::Word) => self.one_word(&c.code, line),
                Some(Place::Spaces) if c.given.all => {
                    parts[at] = Part::Words(format!("split({}, \" \")", c.code));
                }
                Some(_) => {
                    let w = self.free_ident("w");
                    self.st.used.remove(&w);
                    parts[at] = Part::Words(format!(
                        "[{w} for {w} in regex.split({}, '\\s+') when {w} != \"\"]",
                        c.code
                    ));
                    if !c.given.all {
                        self.note(
                            line,
                            format!(
                                "the value of {} is split at white space, and Ansible also reads quotes in it: for an argument with a space make it a list[string]",
                                c.code
                            ),
                        );
                    }
                }
                None => {
                    let own = |t: &&String| place(&parts, at, std::slice::from_ref(*t)).is_none();
                    let text = c.given.texts.iter().find(own);
                    return Err(split_text(text.map_or("", String::as_str), &c.code));
                }
            }
        }
        self.unquote(&mut parts, |parts, at| one_word(parts, at, " "))?;
        let words = shell_words(&parts).ok_or(OPEN)?;
        unexpanded(&words)?;
        Ok(words)
    }

    /// The parts of the script of `shell`, and whether the script needs the
    /// text of a value and not the value as one word. `exact` says that the
    /// place takes the text anyway.
    pub(crate) fn script_parts(
        &mut self,
        text: &str,
        exact: bool,
        line: usize,
    ) -> Result<(Vec<Part>, bool), Reason> {
        let (mut parts, lists) = self.line_parts(text, quoted_word, line)?;
        let mut open = Vec::new();
        let mut raw = exact || !lists.is_empty();
        for part in &mut parts {
            // A script takes the text of the list.
            if let Part::Words(list) = part {
                *part = Part::Code(Code {
                    code: format!("join({list}, \" \")"),
                    level: level::ATOM,
                    string: true,
                    known: None,
                    given: Given::default(),
                });
            }
        }
        for (at, part) in parts.iter().enumerate() {
            let Part::Code(c) = part else { continue };
            if c.known.is_some() {
                continue;
            }
            raw |= c.given.texts.iter().any(|t| !quoted_word(&parts, at, t));
            if !c.given.all {
                raw |= parts.len() == 1 && c.given.texts.is_empty();
                open.push(c.code.clone());
            }
        }
        let mut plain = parts.clone();
        self.unquote(&mut plain, |parts, at| quoted_word(parts, at, " "))?;
        if !raw {
            parts = plain;
            for code in open {
                self.one_word(&code, line);
            }
        }
        Ok((parts, raw))
    }

    /// Takes away the filter `quote`: an insertion is one word without it.
    /// `inside` says that a place stands between quotes, where the shell reads
    /// those of the filter as a part of the text.
    fn unquote(
        &self,
        parts: &mut [Part],
        inside: fn(&[Part], usize) -> bool,
    ) -> Result<(), Reason> {
        for at in 0..parts.len() {
            if let Part::Code(c) = &parts[at]
                && let Some((code, level)) = self.st.quoted.get(&c.code)
            {
                if inside(parts, at) {
                    return Err(QUOTED.into());
                }
                let mut c = c.clone();
                (c.code, c.level) = (code.clone(), *level);
                parts[at] = Part::Code(c);
            }
        }
        Ok(())
    }

    /// Says once in a file that a value stays one word.
    fn one_word(&mut self, code: &str, line: usize) {
        if self.st.one_word.insert(code.to_owned()) {
            self.note(
                line,
                format!(
                    "the value of {code} is one word in a command: Ansible reads the spaces, quotes and other signs in it as a part of the command"
                ),
            );
        }
    }

    /// The parts of a line. A text that the input gives stands in place where
    /// it does not fit an insertion: `fits` says so for the part at an index.
    /// The elements of a list that is joined with spaces are words of their
    /// own: the second result has these lists with the texts of an element.
    fn line_parts(
        &mut self,
        text: &str,
        fits: fn(&[Part], usize, &str) -> bool,
        line: usize,
    ) -> Result<(Vec<Part>, Lists), Reason> {
        let pieces = jinja::pieces(text).map_err(|e| unread(text, &e))?;
        let mut parts = Vec::new();
        let mut lists = Vec::new();
        for piece in &pieces {
            if let Piece::Insert(Expr::Filter(list, name, args)) = piece
                && name == "join"
                && args.list == [Expr::Str(" ".into())]
                && let Ok(t) = self.expr(list, Some(&Ty::strings()), line)
                && t.ty == Ty::strings()
                && t.absent == Absent::Never
            {
                let given = t.given.element();
                lists.push((t.code.clone(), given));
                parts.push(Part::Words(t.code));
                continue;
            }
            let more = self
                .text_parts(std::slice::from_ref(piece), line, false)
                .map_err(|r| self.about(text, r))?;
            parts.extend(more);
        }
        let mut at = 0;
        while let Some(part) = parts.get(at) {
            let inner = match part {
                Part::Code(c) => match (&c.known, self.st.parts.get(&c.code)) {
                    (Some(known), _) if !fits(&parts, at, known) => {
                        Some(vec![Part::Text(known.clone())])
                    }
                    (None, Some(inner)) if !fits(&parts, at, &shown(inner)) => Some(inner.clone()),
                    _ => None,
                },
                _ => None,
            };
            match inner {
                Some(inner) => {
                    parts.splice(at..=at, inner);
                }
                None => at += 1,
            }
        }
        for part in &mut parts {
            if let Part::Code(c) = part
                && self.st.quoted.contains_key(&c.code)
            {
                // The value is one word, whatever its text is.
                c.given = Given::default();
                c.given.all = true;
            }
        }
        Ok((parts, lists))
    }
}

/// The reason for a text that Ansible splits and that no insertion gives.
fn split_text(text: &str, code: &str) -> Reason {
    format!(
        "{code} can be {:?}, and Ansible splits it and reads its quotes: make the value a list[string] with a text for each argument",
        text.replace('\0', "\u{2026}"),
    )
}

/// The words of a line as texts, with the code of an insertion between two
/// U+0000. `None` if a quote is open.
fn texts(parts: &[Part]) -> Option<Vec<String>> {
    let text = |part: &Part| match part {
        Part::Text(t) => t.clone(),
        Part::Code(c) => format!("\0{}\0", c.code),
        Part::Words(code) => format!("\0{code}\0"),
    };
    let words = shell_words(parts)?;
    Some(words.iter().map(|w| w.iter().map(text).collect()).collect())
}

/// The words of the line with `part` at the index `at`.
fn with(parts: &[Part], at: usize, part: Part) -> Option<Vec<String>> {
    let mut parts = parts.to_vec();
    parts[at] = part;
    texts(&parts)
}

/// Whether Ansible makes the same words of a line with the text `t` at the
/// index `at` as an insertion does.
fn one_word(parts: &[Part], at: usize, t: &str) -> bool {
    place(parts, at, &[t.to_owned()]).is_some_and(|p| matches!(p, Place::Word))
}

/// How all the texts stand at the index `at` of the line. `None` if no
/// insertion gives the words of Ansible.
fn place(parts: &[Part], at: usize, given: &[String]) -> Option<Place> {
    let marked = with(parts, at, mark())?;
    let read: Vec<(&String, Option<Vec<String>>)> = given
        .iter()
        .map(|t| (t, with(parts, at, Part::Text(t.clone()))))
        .collect();
    let all = |words: &dyn Fn(&str) -> Vec<String>| {
        read.iter()
            .all(|(t, got)| got.as_ref().is_some_and(|got| *got == words(t)))
    };
    let split = |pieces: &dyn Fn(&str) -> Vec<String>, t: &str| -> Vec<String> {
        let word = |w: &String| match w.as_str() {
            MARK_TEXT => pieces(t),
            _ => vec![w.replace(MARK_TEXT, t)],
        };
        marked.iter().flat_map(word).collect()
    };
    if all(&|t| marked.iter().map(|w| w.replace(MARK_TEXT, t)).collect()) {
        return Some(Place::Word);
    }
    if all(&|t| split(&|t| t.split(' ').map(str::to_owned).collect(), t)) {
        return Some(Place::Spaces);
    }
    let fields = |t: &str| t.split_ascii_whitespace().map(str::to_owned).collect();
    all(&|t| split(&fields, t)).then_some(Place::Fields)
}

/// Whether a shell reads the text `t` at the index `at` of a script as one
/// word and as it is, which an insertion does.
fn quoted_word(parts: &[Part], at: usize, t: &str) -> bool {
    let before = shown(&parts[..at]);
    let mut quote = None;
    let mut chars = before.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('\''), _) => {}
            (_, '\\') => {
                chars.next();
            }
            (None, '\'' | '"') => quote = Some(c),
            _ => {}
        }
    }
    // A command inside of a text, a here-document and a comment have quotes
    // of their own, or none. Outside of quotes the shell reads the most.
    if ["$(", "`", "<<", "#"].iter().any(|s| before.contains(s)) {
        quote = None;
    }
    match quote {
        Some('\'') => !t.contains('\''),
        Some(_) => !t.contains(['"', '$', '`', '\\']),
        None => !t.is_empty() && !t.contains(shell_reads),
    }
}

/// The characters that can mean something to a shell. U+0000 stands for a
/// value.
fn shell_reads(c: char) -> bool {
    !c.is_ascii_alphanumeric() && !"_./:=@%+,-\0".contains(c)
}

/// An error for a word that Ansible would expand with one of the texts that
/// the input gives.
pub(crate) fn unexpanded(words: &[Vec<Part>]) -> Result<(), Reason> {
    for word in words {
        for (at, part) in word.iter().enumerate() {
            let Part::Code(c) = part else { continue };
            for t in &c.given.texts {
                let mut word = word.clone();
                word[at] = Part::Text(t.clone());
                if let Some(reason) = expanded(&shown(&word)) {
                    return Err(format!(
                        "{} can be {:?}, and {reason}",
                        c.code,
                        t.replace('\0', "\u{2026}")
                    ));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code() -> Part {
        Part::Code(Code {
            code: "x".into(),
            level: level::ATOM,
            string: true,
            known: None,
            given: Given::default(),
        })
    }

    fn line(before: &str, after: &str) -> Vec<Part> {
        vec![Part::Text(before.into()), code(), Part::Text(after.into())]
    }

    #[test]
    fn a_value_stands_where_ansible_makes_the_same_words() {
        let rows = [
            ("run ", " end", &["a", "b*"][..], "word"),
            ("run --x=", "", &["a", ""], "word"),
            ("run \"", "\"", &["a b", ""], "word"),
            ("run ", " end", &["a b", "c"], "spaces"),
            ("run ", " end", &["", "c"], "fields"),
            ("run ", " end", &["a  b", " c\n"], "fields"),
            ("run ", " end", &["a 'b c'"], "none"),
            ("run ", " end", &["it's"], "none"),
            ("run ", " end", &["a\\b"], "none"),
            ("run --x=", "", &["a b"], "none"),
            ("run \"", "\"", &["say \"a\""], "none"),
        ];
        for (before, after, given, want) in rows {
            let given: Vec<String> = given.iter().map(|t| (*t).to_owned()).collect();
            let got = match place(&line(before, after), 1, &given) {
                Some(Place::Word) => "word",
                Some(Place::Spaces) => "spaces",
                Some(Place::Fields) => "fields",
                None => "none",
            };
            assert_eq!(got, want, "{before}|{after} {given:?}");
        }
    }

    #[test]
    fn a_shell_reads_a_value_by_the_quotes_around_it() {
        let rows = [
            ("rm ", "a/b-1.txt", true),
            ("rm ", "", false),
            ("rm ", "a b", false),
            ("rm ", "*.log", false),
            ("rm ", "~", false),
            ("rm \"", "a b; *", true),
            ("rm \"", "$HOME", false),
            ("rm '", "$HOME", true),
            ("rm '", "it's", false),
            ("echo \\\"", "a b", false),
            ("echo \"$(ls ", "a b", false),
            ("# don't\nrm ", "a b", false),
        ];
        for (before, t, want) in rows {
            assert_eq!(quoted_word(&line(before, ""), 1, t), want, "{before}{t}");
        }
    }
}
