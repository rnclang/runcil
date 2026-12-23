//! The reference rule for each context of its tables (language.md,
//! section 12.11). The scripts are written as template files, where `$$`
//! is a dollar sign and a backslash stands for itself, so each input is
//! the text of a literal after its escapes.

use super::{Evaluated, Misplaced, Script, prepare};

fn script(text: &str) -> Result<String, Misplaced> {
    prepared(text).map(|script| script.text)
}

fn prepared(text: &str) -> Result<Script, Misplaced> {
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
fn arithmetic_takes_the_text_of_a_value_in_parentheses() {
    for (text, expected) in [
        ("echo $$((5-$a))", "echo $((5-(${rcl_1})))"),
        (r#"echo "n: $$((5-$a))""#, r#"echo "n: $((5-(${rcl_1})))""#),
        (
            "(($a > 1)) && echo $b",
            r#"(((${rcl_1}) > 1)) && echo "${rcl_2}""#,
        ),
        ("echo $$[5-$a]", "echo $[5-(${rcl_1})]"),
        // Quotes and `#` have no meaning there, and `<<` is a shift.
        (r#"echo $$(("$a" + 1))"#, r#"echo $(("(${rcl_1})" + 1))"#),
        (
            "echo $$((16#ff << $a)) $b",
            r#"echo $((16#ff << (${rcl_1}))) "${rcl_2}""#,
        ),
        // The end of the arithmetic, also after parentheses in it
        (
            "echo $$(((1 + $a) * 2)) $b",
            r#"echo $(((1 + (${rcl_1})) * 2)) "${rcl_2}""#,
        ),
        // A command substitution in arithmetic has words of its own.
        (
            "echo $$(( $$(wc -l < $a) + $b ))",
            r#"echo $(( $(wc -l < "${rcl_1}") + (${rcl_2}) ))"#,
        ),
        // The offset and the index take the value without quotes.
        (
            "echo $${v:$a:$b} $${v[$c]}",
            "echo ${v:${rcl_1}:${rcl_2}} ${v[${rcl_3}]}",
        ),
        ("v[$a]=$b", r#"v["${rcl_1}"]="${rcl_2}""#),
    ] {
        assert_eq!(script(text).as_deref(), Ok(expected), "{text}");
    }
}

/// `$i` stands in the place, so that only an `int` can stand there, and
/// `$s` beside it, where the shell takes every value as it is.
#[test]
fn a_place_that_a_shell_evaluates_is_known() {
    use Evaluated::{Argument, Arithmetic, Comparison, Descriptor, Index, Name, Offset};
    for (text, place) in [
        ("echo $$(($i + 1)) $s", Some(Arithmetic)),
        (r#"echo "$$(($i + 1)) $s""#, Some(Arithmetic)),
        (r#"echo $$(("$i" + '$i')) $s"#, Some(Arithmetic)),
        ("echo $$(( (1 + $i) * $i )) $s", Some(Arithmetic)),
        ("echo $$(($${x:-$i})) $s", Some(Arithmetic)),
        ("echo $${x:-$$(($i))} $s", Some(Arithmetic)),
        ("echo $$(( $$(wc -l < $s) + $i ))", Some(Arithmetic)),
        ("echo $$[$i + v[$i]] $s", Some(Arithmetic)),
        ("((n = $i)); echo $s", Some(Arithmetic)),
        ("if (($i > 1)); then echo $s; fi", Some(Arithmetic)),
        (
            "for ((k = 0; k < $i; k++)); do echo $s; done",
            Some(Arithmetic),
        ),
        // Two parentheses are arithmetic, whatever follows. With a space
        // they are subshells.
        ("((cd $i) && ls); echo $s", Some(Arithmetic)),
        ("( (cd $s) && ls )", None),
        ("echo $$( (cd $s) && ls )", None),
        ("echo '$$(($s))' # $$(($s))", None),
        // The offset and the length, and the words of other expansions
        ("echo $${v:$i} $${v:0:$i} $${@:$i} $s", Some(Offset)),
        (r#"echo "$${v:$i}" $${v:"$i"} $s"#, Some(Offset)),
        ("echo $${v[1]:$i} $${v[@]:$i:$i}", Some(Offset)),
        ("echo $${v:-$s} $${v:=$s} $${v:?$s} $${v:+$s}", None),
        ("echo $${v-$s} $${v#a:$s} $${v%$s} $${v/x/$s}", None),
        ("echo $${#v} $${#} $${@} $${?:-$s}", None),
        // The index of an array
        ("echo $${v[$i]} $${#v[$i]} $${!v[$i]} $s", Some(Index)),
        (r#"echo "$${v[$i]}" $${v["$i"]} $s"#, Some(Index)),
        ("echo $${v[1]:-$s} $${v[w[1]+$i]}$s", Some(Index)),
        ("v[$i]=$s", Some(Index)),
        ("v[$i + 1]=$s w[2 + $i]+=$s cmd $s", Some(Index)),
        ("v=($s [$i]=$s [2]=$s); echo $s", Some(Index)),
        ("ls v[$s] [$s]", None),
        // The arguments that a command of the shell evaluates
        (r#"let n=$i "m = $i"; echo $s"#, Some(Argument)),
        ("x=$s let n=$i > $s", Some(Argument)),
        ("true && builtin let n=$i || echo $s", Some(Argument)),
        ("declare -i n=$i; echo $s", Some(Argument)),
        ("f() { local -r -i n=$i; echo $s; }", Some(Argument)),
        ("function f { let n=$i; echo $s; }", Some(Argument)),
        ("time let n=$i; 2> $s let n=$i; echo $s", Some(Argument)),
        ("typeset -xi n=\"$i\"\necho $s", Some(Argument)),
        ("declare -a v=$i; declare -n r=$i; echo $s", Some(Argument)),
        ("declare -ai v=($i 2)\necho $s", Some(Argument)),
        ("declare -a v=($s 2); export x=$s; echo let $s", None),
        (r#"declare n=$s "m=$s" -r; local 'k=$s'"#, None),
        // A comparison of numbers in `[[`
        (
            "[[ $i -eq 1 ]] && [[ $s == $s ]] && echo $s",
            Some(Comparison),
        ),
        (
            r#"[[ $s == a && ( 1 -lt "$i" || 2$i -ge $i ) && -n $s ]]; [ $s -eq 1 ]"#,
            Some(Comparison),
        ),
        ("[[ $s =~ ((a|$s)b) || ! -f $s ]]; echo -eq $s", None),
        // The name of a variable
        (r#"unset $i "v[$i]"; echo $s"#, Some(Name)),
        ("while read -r $i < $s; do echo $s; done", Some(Name)),
        ("IFS=$s read -r line 2> $s; echo $s", None),
        ("printf -v $i '%s' $s; printf '%s' $s", Some(Name)),
        ("[ -v $i ] || test -v v[$i] || [ -n $s ]", Some(Name)),
        ("[[ -v $i && -n $s ]]", Some(Name)),
        (r#"declare "$i=$s"; typeset v[$i]=$s; echo $s"#, Some(Name)),
        // The word after `>&`
        ("echo $s >&$i 2>&1 $s <&$i > $s", Some(Descriptor)),
        ("echo $s >| $s &> $s; echo $s", None),
    ] {
        let script = prepared(text).unwrap();
        let names: Vec<char> = text
            .replace("$$", "  ")
            .split('$')
            .skip(1)
            .filter_map(|rest| rest.chars().next())
            .collect();
        assert_eq!(script.insertions.len(), names.len(), "{text}");
        for (n, (insertion, name)) in script.insertions.iter().zip(names).enumerate() {
            let expected = if name == 'i' { place } else { None };
            assert_eq!(insertion.evaluated, expected, "{text}: insertion {}", n + 1);
        }
    }
}

#[test]
fn a_script_without_insertions_is_its_text() {
    for text in ["echo hi", "for f in \"$$DIR\"/*; do gzip \"$$f\"; done", ""] {
        let expected = text.replace("$$", "$");
        assert_eq!(script(text).as_deref(), Ok(expected.as_str()), "{text}");
    }
}
