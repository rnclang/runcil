//! Scripts of `sh` with hostile values, in the shells of this machine
//! (language.md, section 12.11). `/bin/sh` is `bash` on macOS and `dash` on
//! Debian and Ubuntu.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use rcl_contract::Profile;
use rcl_plan::{ExprKind, Step};

/// A script as the plan holds it.
struct Script {
    text: String,
    /// The names of its variables. Each one holds the value of `v`.
    variables: Vec<String>,
}

/// Check `text`, in which every `@` is an insertion of the parameter `v`.
/// The error is the code of the first diagnostic.
fn script(ty: &str, text: &str) -> Result<Script, String> {
    let lines: String = text
        .replace('$', "$$")
        .replace('@', "$(v)")
        .lines()
        .map(|line| format!("        {line}\n"))
        .collect();
    let source = format!("param v: {ty}\n\nsh:\n    script: f|\n{lines}");
    let contracts = rcl_contract::spec();
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    let plan = rcl_check::check(&parsed, &contracts, &Profile::all(&contracts))
        .map_err(|errors| errors[0].code.to_string())?;
    let Step::Operation(op) = &plan.scenario.steps[0] else {
        panic!("{text}: an operation");
    };
    let arg = |name: &str| {
        op.args
            .iter()
            .find(|a| a.name == name)
            .map(|a| &a.value.kind)
    };
    let Some(ExprKind::List { items }) = arg("cmd") else {
        panic!("{text}: a list");
    };
    let string = |kind: &ExprKind| match kind {
        ExprKind::String { value } => value.clone(),
        other => panic!("{text}: {other:?}"),
    };
    let Some(ExprKind::Map { entries }) = arg("env") else {
        panic!("{text}: a map");
    };
    Ok(Script {
        text: string(&items[3].kind),
        variables: entries.iter().map(|e| string(&e.key.kind)).collect(),
    })
}

/// A directory for the files that a value tries to write.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rcl-script-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// Run a script with the value in each of its variables. Gives its
    /// standard output, and whether the value ran.
    fn run(&self, shell: &str, script: &Script, value: &str) -> (String, bool) {
        let mark = self.0.join("mark");
        assert!(!mark.exists());
        let output = Command::new(shell)
            .args(["-e", "-c", &script.text])
            .envs(script.variables.iter().map(|name| (name, value)))
            .current_dir(&self.0)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let ran = mark.exists();
        if ran {
            std::fs::remove_file(mark).unwrap();
        }
        (String::from_utf8_lossy(&output.stdout).into_owned(), ran)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The shells of this machine.
fn shells() -> Vec<&'static str> {
    ["/bin/sh", "/bin/bash", "/bin/dash", "/bin/ksh", "/bin/zsh"]
        .into_iter()
        .filter(|shell| Path::new(shell).exists())
        .collect()
}

/// Values that write the file `mark` where a shell evaluates them.
const HOSTILE: [&str; 6] = [
    "a[$(echo x > mark)]",
    "a[`echo x > mark`]",
    "$(echo x > mark)",
    "; echo x > mark; ",
    "'; echo x > mark; '",
    "\"; echo x > mark; \"",
];

/// A place that a shell evaluates takes an `int`, also a negative one after
/// a minus, and no other type. Without the rule the value would run.
#[test]
fn only_an_int_stands_where_a_shell_evaluates_a_value() {
    let scratch = Scratch::new("int");
    // The script, its output for -3, and whether every shell can read it.
    for (text, expected, every_shell) in [
        ("echo $((5-@))", "8", true),
        ("echo \"$((-@))\" $(( (1 + @) * 2 ))", "3 -4", true),
        ("echo $(($(echo @) + @))", "-6", true),
        ("((i = 5-@)); echo $i", "8", false),
        (
            "for ((i = @; i < 0; i++)); do echo $i; break; done",
            "-3",
            false,
        ),
        ("echo $[5-@]", "8", false),
        ("v=abcdef; echo ${v:@:2} \"${v:2-@}\"", "de f", false),
        ("v=(a b c); echo ${v[@+3]} \"${v[-1-@]}\"", "a c", false),
        ("v[@+4]=x; echo ${v[1]}", "x", false),
        ("v=([1-@]=x); echo ${v[4]}", "x", false),
        ("let i=5-@; echo $i", "8", false),
        ("let \"i = 5-@\"; echo $i", "8", false),
        ("declare -i i=@; echo $i", "-3", false),
        (
            "if [[ @ -lt 0 && ( 0 -gt @ ) ]]; then echo yes; fi",
            "yes",
            false,
        ),
    ] {
        for ty in ["string", "float", "bool", "duration"] {
            assert_eq!(
                script(ty, text).err().as_deref(),
                Some("RCL2503"),
                "{ty}: {text}"
            );
        }
        let script = script("int", text).unwrap_or_else(|code| panic!("{text}: {code}"));
        for shell in shells() {
            if every_shell || shell == "/bin/bash" {
                let (output, _) = scratch.run(shell, &script, "-3");
                assert_eq!(output.trim_end(), expected, "{shell}: {}", script.text);
            }
        }
    }
    // The names of variables and the descriptor of a redirection
    for text in [
        "read -r @ < /dev/null",
        "unset @",
        "unset \"v[@]\"",
        "declare \"@=x\"",
        "printf -v @ x",
        "[ -v @ ]",
        "[[ -v @ ]]",
        "echo x >&@",
    ] {
        assert_eq!(
            script("string", text).err().as_deref(),
            Some("RCL2503"),
            "{text}"
        );
        assert!(script("int", text).is_ok(), "{text}");
    }

    // The values are hostile: a script that the checker refuses runs them.
    if Path::new("/bin/bash").exists() {
        let refused = Script {
            text: "echo $((${rcl_1} + 1))".to_owned(),
            variables: vec!["rcl_1".to_owned()],
        };
        assert!(scratch.run("/bin/bash", &refused, HOSTILE[0]).1);
    }
}

/// In every script that the checker accepts, the value is data.
#[test]
fn a_hostile_value_stays_data_in_an_accepted_script() {
    let scratch = Scratch::new("data");
    for text in [
        "echo @ x@y \"@\" '@' # @",
        "echo \"$(echo @)\" `echo @`",
        "x=@; echo \"$x\" ${x:-@} \"${y:-@}\" ${y:-'@'}",
        "( (echo @) | cat )",
        "echo $( (echo @) | cat ) $((1 + 2)) @ \"$((3 << 1))\" @",
        "echo $(( $(echo @ | wc -l) + 1 ))",
        "case @ in x) echo 1;; @) echo 2;; *) echo @;; esac",
        "for i in @ \"@\"; do echo \"$i\"; done",
        "f() { echo \"$1\"; }; f @",
        "export v=@; readonly w=@; echo \"$v$w\" > @.txt || true",
        "[ @ = x ] || test -n @ || [ -z \"@\" ]",
        "printf '%s' @; read -r x < /dev/null || echo @ >&2",
        "echo let i=@ -eq @ [@] v[@]",
        "echo x | while read -r x; do echo @; done",
    ] {
        let script = script("string", text).unwrap_or_else(|code| panic!("{text}: {code}"));
        for shell in shells() {
            for value in HOSTILE {
                let (_, ran) = scratch.run(shell, &script, value);
                assert!(!ran, "{shell} ran {value:?}: {}", script.text);
            }
        }
    }
    // Forms that `sh` does not have on every machine
    for text in [
        "[[ @ == x || -n @ || x =~ @ ]] || echo @",
        "v=(@ \"@\"); v[1]=@; v+=(@); echo \"${v[*]}\"",
        "declare x=@ \"y=@\"; local_() { local z=@; }; local_; echo \"$x\"",
        "declare -a v=(@); echo \"${v[*]}\" ${v[0]:-@} ${v[0]#a:@}",
        "echo @ &> /dev/null; echo @ >| /dev/null",
    ] {
        let script = script("string", text).unwrap_or_else(|code| panic!("{text}: {code}"));
        for value in HOSTILE {
            if Path::new("/bin/bash").exists() {
                let (_, ran) = scratch.run("/bin/bash", &script, value);
                assert!(!ran, "/bin/bash ran {value:?}: {}", script.text);
            }
        }
    }
}
