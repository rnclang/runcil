//! No program shows a secret (secrets.md, section 7).
//!
//! [`scenarios`] gives a secret to every argument of the contracts that
//! accepts one, in every form in which a scenario can write it, and to the
//! places outside of an operation that accept one. [`walk`] runs each
//! scenario on the scripted host and on this machine, with every way to
//! report a run, and looks for the value in everything that the program
//! writes. A new operation or argument of the contracts takes part without a
//! change here.

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Stdio;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{fs, thread};

use rcl_contract::{Argument, Contract, Literal, Operation, SessionType, Sink, Target};
use rcl_project::Login;
use rcl_value::value::{base64, format_duration, parse_duration};
use serde_json::{Value, json};

use super::program::{Program, Programs, Source};
use super::trace::{NUMBER, all_output, detach, trace};
use super::world;

/// The secrets of every scenario: the name, the type and the value.
const SECRETS: [(&str, &str, &str); 7] = [
    ("token", "string", "zq7Walk9Token"),
    ("blob", "bytes", "zq7Walk9Blob"),
    // Keys and values of a map, and words of a command line.
    ("names", "string", r#"{"zq7Walk9Key": "zq7Walk9Entry"}"#),
    // No name of a variable and no name of a header.
    (
        "badNames",
        "string",
        r#"{"zq7Walk9 =:\u0000": "zq7Walk9Entry"}"#,
    ),
    ("words", "string", r#"["zq7Walk9Word", "zq7Walk9Flag"]"#),
    ("badWords", "string", r#"["zq7Walk9\u0000Word"]"#),
    ("number", "string", NUMBER),
];

/// The secrets of the wrapper of a run over hosts, by the names of
/// inventory.md, section 5.
const LOGIN: [(&str, &str, &str); 3] = [
    ("identity", "string", "zq7Walk9Identity"),
    ("password", "string", "zq7Walk9Password"),
    ("becomePassword", "string", "zq7Walk9Become"),
];

/// The leaks that are known, each with its issue. The test fails when one of
/// them is gone, so that its entry goes too.
const LEAKS: &[(&str, &str)] = &[];

/// The scenarios that the compiler refuses until an issue is done.
const REFUSED: &[(&str, &str)] = &[];

/// The scenarios whose program does not run to its end until an issue is
/// done. What it shows is not known until then.
const BROKEN: &[(&str, &str)] = &[];

/// A scenario with a secret.
struct Scenario {
    name: String,
    source: String,
    files: Vec<(String, String)>,
    /// Whether the secret reaches a machine if every call succeeds.
    reaches: bool,
    /// Whether the scenario may also run on this machine.
    local: bool,
    /// The options of a run over an inventory, for a scenario that runs on
    /// its hosts.
    hosts: Option<Login>,
}

/// The places on this machine that a scenario works with.
struct Places<'a> {
    /// A directory with the files `public.txt` and `key`, which holds a
    /// secret.
    dir: &'a str,
    /// The start of the URLs of [`serve`].
    url: &'a str,
}

/// How a scenario writes the value of an argument: what the form is, the
/// entries of `values` before the invocation, the text after the name of the
/// argument, and whether the value is valid.
struct Form {
    what: &'static str,
    values: String,
    text: String,
    valid: bool,
}

impl Form {
    fn new(what: &'static str, text: impl Into<String>) -> Form {
        Form {
            what,
            values: String::new(),
            text: text.into(),
            valid: true,
        }
    }

    /// The value `text` behind a name.
    fn named(what: &'static str, text: &str) -> Form {
        Form {
            values: format!("values:\n    given: {text}\n\n"),
            ..Form::new(what, "given")
        }
    }

    fn invalid(self) -> Form {
        Form {
            valid: false,
            ..self
        }
    }
}

/// The forms of a value for `arg` that hold a secret.
fn forms(op: &str, arg: &Argument, places: &Places<'_>) -> Vec<Form> {
    // An exposing sink takes a value only with its mark.
    let e = |secret: &str| match arg.sensitive {
        Sink::Expose => format!("expose({secret})"),
        _ => secret.to_owned(),
    };
    let token = e("token");
    if matches!(arg.name.as_str(), "url" | "to") {
        let url = |text: &str| format!("\"{}\"", text.replace("TOKEN", "$token"));
        let base = places.url;
        return vec![
            Form::new("a whole value that is no URL", token).invalid(),
            Form::new("the path", url(&format!("{base}/TOKEN"))),
            Form::new("the query", url(&format!("{base}/x?key=TOKEN"))),
            Form::new("a redirection", url(&format!("{base}/moved/TOKEN"))),
            Form::new("an endless redirection", url(&format!("{base}/loop/TOKEN"))),
            Form::new("a redirection to ftp", url(&format!("{base}/ftp/TOKEN"))),
            Form::new("a closed connection", url(&format!("{base}/cut/TOKEN"))),
            Form::new(
                "an answer that is no HTTP",
                url(&format!("{base}/bad/TOKEN")),
            ),
            Form::new("a closed port", url("http://127.0.0.1:1/TOKEN")),
            Form::new("the host", url("http://TOKEN.invalid/")),
            // The machine refuses the first two and the space, not the
            // engine before the call.
            Form::new("the user", url("http://TOKEN@127.0.0.1:1/")),
            Form::new("the password", url("http://a:TOKEN@127.0.0.1:1/")),
            Form::new("the port", url("http://127.0.0.1:TOKEN/")).invalid(),
            Form::new("the scheme", url("TOKEN://127.0.0.1/")).invalid(),
            Form::new("a space", url("http://127.0.0.1:1/ TOKEN")),
            Form::named("a name", &url(&format!("{base}/TOKEN"))),
            Form::new("a failed evaluation", "json.decode[string](token)").invalid(),
        ];
    }
    let mut forms = match arg.ty.as_str() {
        "string" | "stream" => vec![
            Form::new("a whole value", token.clone()),
            Form::new("an insertion", format!("\"before $({token}) after\"")),
            Form::named("a name", &format!("\"$({token})\"")),
            Form::new(
                "a failed evaluation",
                format!("json.decode[string]({token})"),
            )
            .invalid(),
        ],
        "map[string]" => {
            let entry = |value: &str| format!("\n        PART: {value}\n        OTHER: \"public\"");
            let decoded = |secret: &str| format!("json.decode[map[string]]({})", e(secret));
            vec![
                Form::new("an entry", entry(&token)),
                Form::new(
                    "an insertion",
                    entry(&format!("\"before $({token}) after\"")),
                ),
                Form::new(
                    "an entry with U+0000",
                    entry(&format!("\"$({token})\\u0000\"")),
                )
                .invalid(),
                // The environment of a process can hold a line feed. A header
                // cannot.
                Form {
                    valid: arg.name != "headers",
                    ..Form::new(
                        "an entry with a line feed",
                        entry(&format!("\"$({token})\\nx\"")),
                    )
                },
                Form::named("a name", &format!("map[string]:{}", entry(&token))),
                Form::new("secret names", decoded("names")),
                Form::new("secret names that are not valid", decoded("badNames")).invalid(),
                Form::new("a failed evaluation", decoded("token")).invalid(),
            ]
        }
        "list[string]" => {
            let tool = r#""sh", "-c", 'cat; echo "$@" >&2; exit 3', "sh""#;
            let decoded = |secret: &str| format!("json.decode[list[string]]({})", e(secret));
            vec![
                Form::new("an element", format!("[{tool}, {token}, \"public\"]")),
                Form::new("the program", format!("[{token}, \"public\"]")),
                Form::new(
                    "an element with U+0000",
                    format!("[{tool}, \"$({token})\\u0000\"]"),
                )
                .invalid(),
                Form::named("a name", &format!("[{tool}, {token}]")),
                Form::new("secret words", decoded("words")),
                Form::new("secret words that are not valid", decoded("badWords")).invalid(),
                Form::new("a failed evaluation", decoded("token")).invalid(),
            ]
        }
        ty => panic!(
            "{op}: write the forms of a secret of the type {ty} for {}",
            arg.name
        ),
    };
    if arg.ty == "stream" {
        forms.push(Form::new("bytes", e("blob")));
    }
    if arg.literal == Some(Literal::Command) {
        forms.push(Form::new(
            "a word",
            format!("\"tool --token=$({token}) public\""),
        ));
        forms.push(Form::new(
            "the first word",
            format!("\"$({token}) public\""),
        ));
        forms.push(Form {
            values: format!(
                "values:\n    given: json.decode[list[string]]({})\n\n",
                e("words")
            ),
            ..Form::new("words of a list", "\"tool $given\"")
        });
    }
    forms
}

/// A value of `arg` without a secret, for an invocation that needs it.
fn neutral(op: &Operation, arg: &Argument, places: &Places<'_>) -> String {
    let Places { dir, url } = places;
    match (op.name.as_str(), arg.name.as_str()) {
        // The process shows everything that it gets.
        (_, "cmd") => r#"["sh", "-c", "env; cat; env >&2; exit 3"]"#.to_owned(),
        ("net.upload", "path") => format!("\"{dir}/public.txt\""),
        ("net.upload", "to") | (_, "url") => format!("\"{url}/public\""),
        (_, "script") => "\"env; cat; env >&2; exit 3\"".to_owned(),
        (_, "path" | "to") => format!("\"{dir}/file\""),
        (_, "text") => "\"Question\"".to_owned(),
        (op, name) => panic!("{op}: write a value for the required argument {name}"),
    }
}

/// The scenarios of the walk.
fn scenarios(contracts: &[Contract], places: &Places<'_>) -> Vec<Scenario> {
    let mut all = Vec::new();
    for op in contracts.iter().flat_map(|c| &c.operations) {
        // Only a module of std/ binds such an argument.
        let args = || op.args.iter().filter(|a| !a.std);
        for arg in args().filter(|a| a.sensitive != Sink::Reject) {
            let mut others = String::new();
            for other in args().filter(|a| a.required && a.name != arg.name) {
                others += &format!("    {}: {}\n", other.name, neutral(op, other, places));
            }
            if arg.name == "password" && op.arg("user").is_some() {
                others += "    user: \"admin\"\n";
            }
            if arg.name == "validate" {
                others += "    content: \"public\"\n";
            }
            // A result is public, and a server can repeat the URL in a
            // header. The author marks such an answer (network.md, section
            // 9.4).
            if arg.name == "url" && op.result.iter().any(|field| field.name == "headers") {
                others += "    sensitive: [\"headers\"]\n";
            }
            for form in forms(&op.name, arg, places) {
                all.push(Scenario {
                    name: format!("{} {}: {}", op.name, arg.name, form.what),
                    source: format!(
                        "{}{}:\n    {}: {}\n{others}    policy:\n        attempts: 2\n        delay: 1ms\n",
                        form.values, op.name, arg.name, form.text
                    ),
                    files: Vec::new(),
                    // The answer of a question reaches no machine.
                    reaches: form.valid && op.name != "prompt.secret",
                    local: true,
                    hosts: None,
                });
            }
        }
    }
    for session in contracts.iter().flat_map(|c| &c.sessions) {
        for arg in session.args.iter().filter(|a| a.sensitive != Sink::Reject) {
            all.extend(settings(session, arg, places));
        }
    }
    all.extend(others(places));
    all
}

/// The scenarios with a secret in the setting `arg` of a session. The step
/// has no result that could hold one: the output of a process that gets no
/// secret is public, whatever the settings of its session are.
fn settings(session: &SessionType, arg: &Argument, places: &Places<'_>) -> Vec<Scenario> {
    let ty = &session.name;
    let mut others = match ty.as_str() {
        // No connection reaches the closed port. The file of known hosts
        // is one of the test, not that of the user.
        "ssh" => vec![
            "host: \"127.0.0.1\"".to_owned(),
            "port: 1".to_owned(),
            "user: \"admin\"".to_owned(),
            format!("knownHosts: \"{}/known\"", places.dir),
        ],
        "sudo" => vec!["user: \"root\"".to_owned()],
        name => panic!("write the settings of a session of the type {name}"),
    };
    if arg.name == "passphrase" {
        others.push("identity: \"public\"".to_owned());
    }
    let block = |indent: &str| others.iter().map(|o| format!("{indent}{o}\n")).collect();
    let (outer, inner): (String, String) = (block("        "), block("                "));
    let mut forms = forms(ty, arg, places);
    forms.push(Form::new("a line feed", "\"$token\\nx\""));
    forms.push(Form::new("U+0000", "\"$token\\u0000x\""));
    let mut all = vec![Scenario {
        name: format!("{ty} {}: a session of the file", arg.name),
        source: format!(
            "sessions:\n    box: {ty}:\n{outer}        {}: token\n\nbox.directory \"/srv/app\"\n",
            arg.name
        ),
        files: Vec::new(),
        reaches: true,
        // The waits between the tries would take real time.
        local: false,
        hosts: None,
    }];
    // A setting at the top of a file cannot read a value, one in a group
    // can.
    all.extend(forms.into_iter().map(|form| Scenario {
        name: format!("{ty} {}: {}", arg.name, form.what),
        source: format!(
            "{}group \"Remote\":\n    sessions:\n        box: {ty}:\n{inner}                {}: {}\n    steps:\n        box.directory \"/srv/app\":\n            policy:\n                timeout: 100ms\n",
            form.values, arg.name, form.text
        ),
        files: Vec::new(),
        reaches: form.valid,
        // A test asks no sudo of this machine for a password.
        local: ty != "sudo",
        hosts: None,
    }));
    all
}

/// The places outside of the arguments that accept a secret, and results
/// that hold one.
fn others(places: &Places<'_>) -> Vec<Scenario> {
    let mut all = Vec::new();
    let mut add = |name: &str, reaches: bool, source: &str| {
        all.push(Scenario {
            name: name.to_owned(),
            source: source.replace("DIR", places.dir).replace("URL", places.url),
            files: Vec::new(),
            reaches,
            local: true,
            hosts: None,
        });
    };
    // An evaluation error quotes no operand.
    for expr in [
        "parse[int](token)",
        "parse[float](token)",
        "parse[bool](token)",
        "parse[duration](token)",
        "parse[datetime](token)",
        "parse[int](number) * 9223372036854775807",
        "parse[int](number) / (parse[int](number) - parse[int](number))",
        "parse[int](\"$(number)0000000000\")",
        "json.decode[int](token)",
        "json.decode[list[int]](words)",
        "json.decode[map[int]](names)",
        "json.decode[map[string]](names)[\"other\"]",
        "json.decode[map[string]](words)",
        "json.decode[list[string]](words)[9]",
        "yaml.decode[list[string]](token)",
        "yaml.decode[any](\"$token: [\")",
        "base64.decode(\"$token!\")",
        "hex.decode(token)",
        "regex.matches(\"x\", \"$token[\")",
        "regex.replace(token, \"$token(\", \"\")",
        "version.lt(token, \"1.0\")",
        "convert[int](parse[float](\"$(number).5\"))",
    ] {
        add(
            &format!("values: {expr}"),
            false,
            &format!("values:\n    n: {expr}\n"),
        );
    }
    add(
        "a value of match that fits no case",
        false,
        "values:\n    n: match token\n        \"other\": 1\n",
    );
    add(
        "a template that fails with a secret",
        false,
        "template word:\n    param text: string\n\n    text: \"$(parse[int](text))\"\n\nvalues:\n    n: render(word, token)\n",
    );
    add(
        "a template that takes no line break",
        false,
        "template word:\n    param text: string\n\n    text: \"x = $text\"\n\nvalues:\n    n: render(word, \"$token\\n\")\n",
    );
    add(
        "a match step that no case fits",
        false,
        "match token:\n    \"other\":\n        message \"x\"\n",
    );
    add(
        "a match step over a number that no case fits",
        false,
        "match parse[int](number):\n    1:\n        message \"x\"\n",
    );
    add(
        "a guard that fails",
        false,
        "exec [\"true\"], when: parse[bool](token)\n",
    );
    add(
        "each over a map with secret names",
        true,
        "exec [\"cat\"]:\n    each: name, word in json.decode[map[string]](names)\n    stdin: \"$name $word\"\n",
    );
    add(
        "each over a list of secrets",
        true,
        "exec [\"cat\"]:\n    each: word in json.decode[list[string]](words)\n    stdin: word\n",
    );
    add(
        "each over a list that is not valid",
        false,
        "exec [\"cat\"]:\n    each: word in json.decode[list[string]](token)\n    stdin: word\n",
    );
    add(
        "a group for each entry of a secret map",
        true,
        "group \"Work\":\n    each: name, word in json.decode[map[string]](names)\n    steps:\n        exec [\"cat\"], stdin: \"$name $word\"\n",
    );
    for condition in [
        "failedWhen: result.stdout != \"\"",
        "failedWhen: parse[bool](result.stdout)",
        "changedWhen: parse[bool](result.stdout)",
    ] {
        add(
            &format!("a process with {condition}"),
            true,
            &format!("exec [\"cat\"]:\n    stdin: token\n    policy.{condition}\n"),
        );
    }
    add(
        "an output that fails",
        true,
        "exec [\"cat\"]:\n    stdin: token\n    output: parse[int](result.stdout)\n",
    );
    add(
        "the message of a failure is public",
        true,
        "exec [\"sh\", \"-c\", \"cat >&2; exit 3\"] as failed:\n    stdin: token\n    policy.allowFail: true\n\nmessage failed.error.message if failed.error != null else \"no error\"\n",
    );
    add(
        "the result of a failure in the hooks",
        true,
        "exec [\"sh\", \"-c\", \"cat >&2; exit 3\"]:\n    stdin: token\n    on failure:\n        exec [\"cat\"], stdin: result.stderr ?? \"\"\n        message result.error.message if result.error != null else \"no error\"\n    always:\n        exec [\"sh\", \"-c\", \"cat; exit 4\"], stdin: result.stdout ?? \"\"\n",
    );
    add(
        "a handler with a secret after a failure",
        true,
        "handler shown:\n    exec [\"sh\", \"-c\", \"cat; exit 3\"], stdin: token\n\nexec [\"cat\"]:\n    stdin: token\n    notify: shown\n",
    );
    add(
        "a script with an insertion",
        true,
        "sh \"echo $(expose(token)); echo $(expose(token)) >&2; exit 3\"\n",
    );
    add(
        "the outputs of a group and of a match step",
        true,
        "group \"Work\" as work:\n    steps:\n        exec [\"cat\"] as read, stdin: token\n    output: read.stdout\n\nmatch work.succeeded as chosen:\n    true:\n        output: work.output\n    false:\n        output: token\n\nexec [\"cat\"], stdin: chosen.output\n\nvalues:\n    n: parse[int](chosen.output)\n",
    );
    add(
        "the iterations of a step",
        true,
        "exec [\"cat\"] as all:\n    each: word in json.decode[list[string]](words)\n    stdin: word\n    output: result.stdout\n\nexec [\"cat\"]:\n    each: one in all.iterations\n    stdin: one.stdout ?? \"\"\n\nvalues:\n    n: parse[int](join(all.items, \"\"))\n",
    );
    // The author marks what the scenario did not get from a secret.
    add(
        "a file that the author marks",
        true,
        "fs.read \"DIR/key\" as key, sensitive: true\n\nexec [\"sh\", \"-c\", \"cat; cat >&2; exit 3\"], stdin: key.output\n",
    );
    add(
        "a process that the author marks",
        false,
        "exec [\"sh\", \"-c\", \"cat DIR/key; cat DIR/key >&2; exit 3\"], sensitive: true\n",
    );
    // A public string can identify an account. Even the reason of a
    // failure must leave it out when the author marks the whole step.
    add(
        "a private program and its separately marked hook",
        true,
        "exec [\"DIR/zq7Walk9MissingProgram\"]:\n    title: \"Checking the account\"\n    sensitive: true\n    always:\n        exec [\"DIR/zq7Walk9MissingHook\"]:\n            title: \"Finishing the check\"\n            sensitive: true\n",
    );
    add(
        "a private path in a failed read",
        true,
        "fs.read \"DIR/zq7Walk9MissingFile\", sensitive: true\n",
    );
    add(
        "a response that the author marks",
        true,
        "http.get \"URL/secret\" as page:\n    sensitive: true\n    policy.allowFail: true\n\nexec [\"cat\"], stdin: page.body ?? token\n",
    );
    add(
        "a file whose check shows its content",
        true,
        "file \"DIR/checked\":\n    content: \"$token\\n\"\n    validate: [\"sh\", \"-c\", 'cat \"$1\" >&2; exit 1', \"check\"]\n",
    );
    add(
        "a new content of a file",
        true,
        "file \"DIR/public.txt\":\n    content: \"$token\\n\"\n",
    );
    add(
        "a hidden answer",
        true,
        "prompt.secret \"Password\" as asked:\n    default: token\n\nexec [\"cat\"], stdin: asked.output\n",
    );
    add(
        "a random string that a file keeps",
        true,
        "random.string 16 as made, path: \"DIR/key\"\n\nexec [\"sh\", \"-c\", \"cat; exit 3\"], stdin: made.output\n",
    );
    all.push(Scenario {
        name: "a module that gets a secret and gives one".to_owned(),
        source: "import \"./login.rcl\"\n\nlogin as reply:\n    using:\n        password: \"Bearer $token\"\n\nexec [\"cat\"], stdin: reply.output\n\nvalues:\n    n: parse[int](reply.output)\n"
            .to_owned(),
        files: vec![(
            "login.rcl".to_owned(),
            "secret password: string\n\nexec [\"cat\"] as reply, stdin: password\n\noutput: \"ticket $(reply.stdout)\"\n"
                .to_owned(),
        )],
        reaches: true,
        local: true,
        hosts: None,
    });
    all.push(Scenario {
        name: "a module that fails with a secret".to_owned(),
        source: "import \"./login.rcl\"\n\nlogin:\n    using:\n        password: json.decode[string](token)\n"
            .to_owned(),
        files: vec![(
            "login.rcl".to_owned(),
            "secret password: string\n\nexec [\"cat\"], stdin: password\n".to_owned(),
        )],
        reaches: false,
        local: true,
        hosts: None,
    });
    for (name, source, module) in [
        (
            "a sudo through ssh, both with a password",
            "sessions:\n    web: ssh:\n        host: \"127.0.0.1\"\n        user: \"admin\"\n        password: token\n    root: sudo:\n        via: web\n        password: \"$token!\"\n\nroot.exec [\"cat\"] as shown, stdin: token\n\nroot.file \"/etc/app\", content: shown.stdout\n",
            None,
        ),
        (
            "a session of a module that gets its password",
            "import \"./login.rcl\"\n\nlogin:\n    using:\n        password: \"$token!\"\n",
            Some(
                "secret password: string\n\nsessions:\n    root: sudo:\n        password: password\n\nroot.exec [\"cat\"], stdin: password\n",
            ),
        ),
        (
            "a module that works on a session with a password",
            "import \"./login.rcl\"\n\nsessions:\n    root: sudo:\n        password: token\n\nlogin:\n    using:\n        box: root\n        password: token\n",
            Some(
                "session box: host\n\nsecret password: string\n\nbox.exec [\"cat\"], stdin: password\n",
            ),
        ),
    ] {
        let module = module.map(|text| ("login.rcl".to_owned(), text.to_owned()));
        all.push(Scenario {
            name: name.to_owned(),
            source: source.to_owned(),
            files: module.into_iter().collect(),
            reaches: true,
            local: false,
            hosts: None,
        });
    }
    // The wrapper of a run over an inventory has secrets of its own
    // (inventory.md, section 5).
    let key = Login {
        identity: true,
        ..Login::default()
    };
    let password = Login {
        password: true,
        ..Login::default()
    };
    let sudo = Login {
        sudo: true,
        sudo_password: true,
        ..key.clone()
    };
    for (what, login) in [
        ("a key", key),
        ("a password", password),
        ("a key and a password of sudo", sudo),
    ] {
        all.push(Scenario {
            name: format!("a run over hosts with {what}"),
            source: "exec [\"cat\"] as shown, stdin: token\n\nfile \"/etc/app\", content: shown.stdout\n"
                .to_owned(),
            files: Vec::new(),
            reaches: true,
            local: false,
            hosts: Some(login),
        });
    }
    all
}

/// The declarations of the secrets, and the scenario after them.
fn declared(source: &str) -> String {
    let secrets: String = SECRETS
        .iter()
        .map(|(name, ty, _)| format!("secret {name}: {ty}\n"))
        .collect();
    // An import stands before every declaration.
    match source
        .strip_prefix("import ")
        .and_then(|s| s.split_once('\n'))
    {
        Some((import, rest)) => format!("import {import}\n\n{secrets}{rest}"),
        None => format!("{secrets}\n{source}"),
    }
}

/// How the scripted host answers the calls of a run.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Answers {
    Success,
    /// The machine refuses: a process ends with an exit code, a server
    /// answers 500.
    Refused,
    /// A signal ends the process, and any other call fails.
    Ended,
    /// The connection is lost, and the outcome is not known.
    Lost,
}

/// The scripted host of one run. Its processes print the secret.
struct Host<'a> {
    contracts: &'a [Contract],
    answers: Answers,
    clock: i64,
    /// Whether a request held a secret.
    reached: bool,
}

impl Host<'_> {
    fn answer(&mut self, request: &Value) -> Result<Value, String> {
        Ok(match request["request"].as_str() {
            Some("call") => {
                self.reached |= trace(&request.to_string()).is_some();
                self.call(request)?
            }
            Some("open") => {
                self.reached |= trace(&request.to_string()).is_some();
                match self.answers {
                    // A sudo reads no system.
                    Answers::Success if request["type"] != "ssh" => json!({"machine": "box"}),
                    Answers::Success => json!({"machine": "box", "kernel": "Linux"}),
                    _ => json!({"machine": "box", "failure": {"code": "RCL5301"}}),
                }
            }
            Some("close") => json!({}),
            Some("sleep") => {
                let duration = request["duration"]["$duration"].as_str();
                self.clock += duration
                    .and_then(parse_duration)
                    .ok_or_else(|| format!("{request}"))?;
                json!({"clock": {"$duration": format_duration(self.clock)}})
            }
            Some("secret") => {
                let (_, ty, value) = SECRETS
                    .iter()
                    .chain(&LOGIN)
                    .find(|(name, ..)| request["name"] == *name)
                    .ok_or_else(|| format!("no secret for {request}"))?;
                match *ty {
                    "bytes" => json!({"value": {"$bytes": base64::encode(value.as_bytes())}}),
                    _ => json!({"value": value}),
                }
            }
            Some("terminal") => json!({"line": "zq7Walk9Typed"}),
            _ => return Err(format!("the harness does not answer {request}")),
        })
    }

    fn call(&self, request: &Value) -> Result<Value, String> {
        let name = request["operation"].as_str().unwrap_or_default();
        if name == "exec" {
            let code = i64::from(self.answers != Answers::Success) * 3;
            let mut answer = json!({"result": {
                "exitCode": code,
                "stdout": "zq7Walk9Stdout\n",
                "stderr": "zq7Walk9Stderr\n",
            }});
            match self.answers {
                Answers::Ended => answer["failure"] = json!({"code": "RCL5104"}),
                Answers::Lost => answer["failure"] = json!({"code": "RCL5304"}),
                _ => {}
            }
            return Ok(answer);
        }
        match (self.answers, name) {
            (Answers::Success, _) => {}
            (Answers::Refused, _) if name.starts_with("http.") => {}
            (Answers::Refused, _) => return Ok(json!({"failure": {"code": "RCL5201"}})),
            (Answers::Ended, _) => return Ok(json!({"failure": {"code": "RCL5206"}})),
            (Answers::Lost, _) => return Ok(json!({"failure": {"code": "RCL5304"}})),
        }
        // Calls inside an operation, which no contract has.
        match name {
            "fs.stat" => return Ok(json!({"result": {"output": null}})),
            "fs.open" => return Ok(json!({"result": {"content": "zq7Walk9Content"}})),
            _ => {}
        }
        let op = self
            .contracts
            .iter()
            .flat_map(|c| &c.operations)
            .find(|op| op.name == name)
            .ok_or_else(|| format!("no contract has {request}"))?;
        // A result holds a secret if the contract or the author says so.
        let secret = name == "fs.read"
            || name == "random.string"
            || request["args"]["url"]
                .as_str()
                .is_some_and(|url| url.ends_with("/secret"));
        let text = if secret { "zq7Walk9Result" } else { "" };
        let mut result = json!({"changed": true});
        for field in &op.result {
            result[&field.name] = match (field.name.as_str(), field.ty.as_str()) {
                ("statusCode", _) if self.answers == Answers::Refused => 500.into(),
                ("statusCode", _) => 200.into(),
                (_, "string") => text.into(),
                (_, "map[string]") => json!({"$map": {"x-result": text}}),
                (_, ty) => return Err(format!("no answer of the type {ty} for {request}")),
            };
        }
        Ok(json!({ "result": result }))
    }
}

/// The options of a run. A dry run comes first, because a run changes what
/// it finds.
const REPORTS: [(&str, &[&str]); 5] = [
    ("json", &["--dry-run", "--verbose"]),
    ("text", &["--dry-run", "--verbose"]),
    ("json", &["--verbose"]),
    ("text", &[]),
    ("text", &["--verbose"]),
];

/// Runs a scenario on the scripted host. Gives the leak that it finds.
fn scripted(
    program: &Program,
    index: usize,
    scenario: &Scenario,
    contracts: &[Contract],
    inventory: &str,
) -> Result<Option<String>, String> {
    let inventory = scenario.hosts.as_ref().map(|_| inventory);
    let mut leak = None;
    for (events, options) in REPORTS {
        let dry = options.contains(&"--dry-run");
        for answers in [
            Answers::Success,
            Answers::Refused,
            Answers::Ended,
            Answers::Lost,
        ] {
            let mut host = Host {
                contracts,
                answers,
                clock: 0,
                reached: false,
            };
            let mut command = program.command(events);
            command.args(options).args(inventory);
            let case = json!({"case": index, "args": {}});
            let (output, served) = world::scripted(command, &case, |r| host.answer(r))?;
            let text = all_output(&output);
            served.map_err(|e| format!("{answers:?}: {e}"))?;
            if !matches!(output.status.code(), Some(0 | 1)) {
                return Err(format!("{answers:?}: {}: {text}", output.status));
            }
            if answers == Answers::Success && !dry && host.reached != scenario.reaches {
                let what = if host.reached { "a" } else { "no" };
                return Err(format!("{what} secret reached a machine: {text}"));
            }
            leak = leak.or(trace(&text).map(|line| format!("{events} {options:?}: {line}")));
        }
    }
    Ok(leak)
}

/// Runs a scenario on this machine. Gives the leak that it finds.
fn local(program: &Program, index: usize) -> Result<Option<String>, String> {
    let mut leak = None;
    for (events, options) in REPORTS {
        let mut command = program.command(events);
        command.args(options);
        for (name, _, value) in SECRETS {
            command.env(format!("RUNCIL_SECRET_{name}"), value);
        }
        detach(&mut command);
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let mut input = child.stdin.take().expect("a piped input");
        let _ = write!(input, "{}", json!({"case": index, "args": {}}));
        drop(input);
        let output = child.wait_with_output().map_err(|e| e.to_string())?;
        let text = all_output(&output);
        if !matches!(output.status.code(), Some(0 | 1)) {
            return Err(format!("{}: {text}", output.status));
        }
        leak = leak.or(trace(&text).map(|line| format!("{events} {options:?}: {line}")));
    }
    Ok(leak)
}

/// A server that repeats the path of a request in the headers of its answer.
fn serve(listener: &TcpListener) {
    for stream in listener.incoming() {
        let Ok(stream) = stream else { return };
        let port = listener.local_addr().expect("an address").port();
        // A client can close the connection at any time.
        thread::spawn(move || {
            let _ = respond(stream, port);
        });
    }
}

fn respond(mut stream: TcpStream, port: u16) -> io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut first = String::new();
    reader.read_line(&mut first)?;
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    io::copy(&mut reader.take(length), &mut io::sink())?;
    let path = first.split(' ').nth(1).unwrap_or_default();
    let (place, rest) = path
        .trim_start_matches('/')
        .split_once('/')
        .unwrap_or_default();
    let (status, location) = match place {
        "cut" => return Ok(()),
        "bad" => return stream.write_all(b"SSH-2.0-server\r\n"),
        "moved" => ("302 Found", format!("http://127.0.0.1:{port}/gone/{rest}")),
        "loop" => ("302 Found", format!("/loop/{rest}")),
        "ftp" => ("302 Found", format!("ftp://127.0.0.1/{rest}")),
        _ => ("500 Internal Server Error", String::new()),
    };
    let body = if path == "/secret" {
        "zq7Walk9Body"
    } else {
        "public"
    };
    write!(stream, "HTTP/1.1 {status}\r\nConnection: close\r\n")?;
    if !location.is_empty() {
        write!(stream, "Location: {location}\r\n")?;
    }
    write!(stream, "Content-Length: {}\r\n\r\n{body}", body.len())
}

/// Runs `work` for the numbers below `count` on several threads.
fn parallel(count: usize, work: impl Fn(usize) + Sync) {
    let next = AtomicUsize::new(0);
    let threads = thread::available_parallelism().map_or(2, |n| n.get().min(8));
    thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= count {
                        return;
                    }
                    work(index);
                }
            });
        }
    });
}

/// Runs every scenario, and compares what leaks with what is known to.
pub fn walk() {
    let work = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("walk-{}", std::process::id()));
    fs::create_dir(&work).expect("a new directory for the files");
    fs::write(work.join("public.txt"), "one\ntwo\n").unwrap();
    fs::write(work.join("key"), "zq7Walk9Kept\n").unwrap();
    fs::write(work.join("known"), "").unwrap();
    fs::write(work.join("hosts.yaml"), "hosts: {web01: {}, web02: {}}\n").unwrap();
    let inventory = format!("--inventory={}", work.join("hosts.yaml").display());
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || serve(&listener));
    let places = Places {
        dir: work.to_str().expect("a path of UTF-8"),
        url: &url,
    };
    let contracts = rcl_contract::spec();
    let mut problems = Vec::new();
    let leaks = Mutex::new(BTreeMap::new());
    let mut all = scenarios(&contracts, &places);
    let mut refused = BTreeMap::new();
    let failures = Mutex::new(BTreeMap::new());
    for on_script in [true, false] {
        all.retain(|scenario| on_script || scenario.local);
        let programs = Programs::new(if on_script { "scripted" } else { "local" }, on_script);
        let host: Target = programs.host();
        let mut checked = Vec::new();
        all.retain(|scenario| {
            let source = Source {
                entry: &declared(&scenario.source),
                files: &scenario.files,
                target: None,
                hosts: scenario.hosts.clone(),
            };
            match programs.check(&source, &host) {
                Ok(case) => {
                    checked.push(case);
                    true
                }
                Err(e) => {
                    refused.insert(scenario.name.clone(), e);
                    false
                }
            }
        });
        let program = programs
            .build("secrets", &host, &checked)
            .expect("the program");
        parallel(all.len(), |index| {
            let scenario = &all[index];
            let leak = match on_script {
                true => scripted(&program, index, scenario, &contracts, &inventory),
                false => local(&program, index),
            };
            match leak {
                Ok(Some(leak)) => {
                    let mut leaks = leaks.lock().unwrap();
                    leaks.entry(scenario.name.clone()).or_insert(leak);
                }
                Ok(None) => {}
                Err(e) => {
                    let failure = format!("{e}\n{}", scenario.source);
                    let mut failures = failures.lock().unwrap();
                    failures.entry(scenario.name.clone()).or_insert(failure);
                }
            }
        });
        println!(
            "secrets: {} scenarios on {}",
            all.len(),
            if on_script {
                "the scripted host"
            } else {
                "this machine"
            }
        );
    }
    let failures = failures.into_inner().unwrap();
    problems.extend(compare("does not end as it should", BROKEN, failures));
    problems.extend(compare(
        "shows a secret",
        LEAKS,
        leaks.into_inner().unwrap(),
    ));
    problems.extend(compare("does not compile", REFUSED, refused));
    let _ = fs::remove_dir_all(&work);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The differences between what is known and what the walk found.
fn compare(what: &str, known: &[(&str, &str)], mut got: BTreeMap<String, String>) -> Vec<String> {
    let mut problems = Vec::new();
    for (name, issue) in known {
        match got.remove(*name) {
            Some(reason) => println!("{issue}: {name} {what}: {reason}"),
            None => problems.push(format!(
                "{name}: this no longer {what}: remove the entry of {issue}"
            )),
        }
    }
    problems.extend(
        got.into_iter()
            .map(|(name, reason)| format!("{name} {what}: {reason}")),
    );
    problems
}

#[test]
fn a_new_leak_and_a_leak_that_is_gone_both_fail_the_walk() {
    let known = [("old", "rnclang/runtime#1"), ("gone", "rnclang/runtime#2")];
    let got = [("old", "x"), ("new", "y")].map(|(k, v)| (k.to_owned(), v.to_owned()));
    let problems = compare("leaks", &known, BTreeMap::from(got));
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(problems[0].starts_with("gone:") && problems[1].starts_with("new leaks"));
}
