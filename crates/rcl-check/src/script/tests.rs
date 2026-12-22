//! The reference rule for each context of its tables (language.md,
//! section 12.11). The scripts are written as template files, where `$$`
//! is a dollar sign and a backslash stands for itself, so each input is
//! the text of a literal after its escapes.

use super::{Misplaced, prepare};

fn script(text: &str) -> Result<String, Misplaced> {
    let parsed = rcl_syntax::parse_template("script.rclt", text.as_bytes());
    assert!(
        parsed.diagnostics.is_empty(),
        "{text}: {:?}",
        parsed.diagnostics
    );
    prepare(parsed.body.as_ref().expect("a body"))
}

#[test]
fn each_context_writes_its_reference() {
    for (text, expected) in [
        // plain, single and double quotes, and a comment
        ("echo $a", r#"echo "${rcl_1}""#),
        ("echo x$a.txt", r#"echo x"${rcl_1}".txt"#),
        (r#"echo "to $a""#, r#"echo "to ${rcl_1}""#),
        ("echo 'to $a'", r#"echo 'to '"${rcl_1}"''"#),
        ("echo # $a\necho $b", "echo # ${rcl_1}\necho \"${rcl_2}\""),
        ("#$a", "#${rcl_1}"),
        // `#` inside a word is data
        ("echo a#$a", r#"echo a#"${rcl_1}""#),
        ("echo 'a'#$a", r#"echo 'a'#"${rcl_1}""#),
        // `(` opens plain, `)` closes it, and a `)` of the only context
        // changes nothing
        (
            r#"echo "$$(echo $a) $b""#,
            r#"echo "$(echo "${rcl_1}") ${rcl_2}""#,
        ),
        ("(echo 'x' $a)", r#"(echo 'x' "${rcl_1}")"#),
        ("echo ) $a", r#"echo ) "${rcl_1}""#),
        (r#""$$((1 + 2)) $a""#, r#""$((1 + 2)) ${rcl_1}""#),
        // `${` keeps the quotes around it, and `#` in its word is data
        ("$${x:- #$a}", r#"${x:- #"${rcl_1}"}"#),
        (r#""$${x:-$a}""#, r#""${x:-${rcl_1}}""#),
        ("$${x:-'$a'} $b", r#"${x:-''"${rcl_1}"''} "${rcl_2}""#),
        (r#"$${x:-"$a"}"#, r#"${x:-"${rcl_1}"}"#),
        (
            "$${x:-$${y:-$a}} $b",
            r#"${x:-${y:-"${rcl_1}"}} "${rcl_2}""#,
        ),
        (
            r#"$${x:-$$(echo "}" $a)} $b"#,
            r#"${x:-$(echo "}" "${rcl_1}")} "${rcl_2}""#,
        ),
        // A backslash passes over the character after it
        (r"echo \' $a", r#"echo \' "${rcl_1}""#),
        (r#""\" $a""#, r#""\" ${rcl_1}""#),
        (r"echo \\$a", r#"echo \\"${rcl_1}""#),
        (r"echo \# $a", r#"echo \# "${rcl_1}""#),
        (r"echo '\' $a", r#"echo '\' "${rcl_1}""#),
        // `$(...)` is an insertion as well
        ("echo $(len(x)) $a", r#"echo "${rcl_1}" "${rcl_2}""#),
    ] {
        assert_eq!(script(text).as_deref(), Ok(expected), "{text}");
    }
}

#[test]
fn case_patterns_do_not_close_a_command_substitution() {
    for (text, expected) in [
        (
            r#""$$(case x in x) echo $a;; esac) $b""#,
            r#""$(case x in x) echo "${rcl_1}";; esac) ${rcl_2}""#,
        ),
        (
            r#""$$(case x in (x) echo $a;; esac) $b""#,
            r#""$(case x in (x) echo "${rcl_1}";; esac) ${rcl_2}""#,
        ),
        (
            r#""$$(case x in a|b) echo $a;; *) echo; esac) $b""#,
            r#""$(case x in a|b) echo "${rcl_1}";; *) echo; esac) ${rcl_2}""#,
        ),
        // Each nested case has its own patterns.
        (
            "\"$$(case x in\n  x) case y in y) echo $a;; esac;;\nesac) $b\"",
            "\"$(case x in\n  x) case y in y) echo \"${rcl_1}\";; esac;;\nesac) ${rcl_2}\"",
        ),
        // `case` is a reserved word only as the first word of a command.
        (
            r#""$$(echo case x in x) $a""#,
            r#""$(echo case x in x) ${rcl_1}""#,
        ),
        (
            r#"echo "$$(echo if case x in x) << $a""#,
            r#"echo "$(echo if case x in x) << ${rcl_1}""#,
        ),
        (
            r#""$$(if true; then case x in x) echo;; esac; fi) $a""#,
            r#""$(if true; then case x in x) echo;; esac; fi) ${rcl_1}""#,
        ),
        // A quoted word is no reserved word.
        (r#""$$('case' x) $a""#, r#""$('case' x) ${rcl_1}""#),
    ] {
        assert_eq!(script(text).as_deref(), Ok(expected), "{text}");
    }
}

#[test]
fn misplaced_insertions_are_at_their_dollar_sign() {
    for (text, column) in [
        ("cat <<EOF\n$a", 0),
        ("cat <<EOF $a", 10),
        ("cat <<'EOF'\n'$a'", 0),
        ("echo $a; cat <<-EOF $b", 20),
        (r"echo \$a", 6),
        (r#"echo "\$a""#, 7),
        (r"echo $${x:-\$a}", 12),
    ] {
        let error = script(text).unwrap_err();
        let start = text.rfind('$').unwrap();
        let start = u32::try_from(start).unwrap();
        assert_eq!(error.at.start, start, "{text}: {error:?}");
        if column > 0 {
            let line_start = text[..start as usize].rfind('\n').map_or(0, |i| i + 1);
            assert_eq!(start as usize - line_start, column, "{text}");
        }
    }
}

#[test]
fn a_here_document_operator_in_quotes_or_after_a_backslash_is_text() {
    for (text, expected) in [
        (r#"echo "<<" $a"#, r#"echo "<<" "${rcl_1}""#),
        ("echo '<<' $a", r#"echo '<<' "${rcl_1}""#),
        (r"echo \<< $a", r#"echo \<< "${rcl_1}""#),
        ("echo # <<\necho $a", "echo # <<\necho \"${rcl_1}\""),
        ("echo $a <<EOF", r#"echo "${rcl_1}" <<EOF"#),
    ] {
        assert_eq!(script(text).as_deref(), Ok(expected), "{text}");
    }
}

#[test]
fn a_script_without_insertions_is_its_text() {
    for text in ["echo hi", "for f in \"$$DIR\"/*; do gzip \"$$f\"; done", ""] {
        let expected = text.replace("$$", "$");
        assert_eq!(script(text).as_deref(), Ok(expected.as_str()), "{text}");
    }
}
