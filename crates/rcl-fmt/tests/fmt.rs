//! Tests of the formatter: the formatted cases of slice 1, and formatting
//! twice.

use rcl_fmt::format;

fn format_ok(source: &str) -> String {
    format("main.rcl", source.as_bytes()).unwrap_or_else(|d| panic!("{source:?}: {d:?}"))
}

#[test]
fn formatted_cases_of_slice_1() {
    let path = rcl_spec::dir().join("conformance/syntax/slice1.yaml");
    let cases = rcl_conformance::syntax_cases(&path).expect("the cases of slice 1");
    let mut checked = 0;
    let mut failed = Vec::new();
    for case in &cases {
        let Some(want) = &case.formatted else {
            continue;
        };
        checked += 1;
        let got = format_ok(&case.source);
        if &got != want {
            failed.push(format!("{}:\n got {got:?}\nwant {want:?}", case.name));
        }
    }
    assert!(checked >= 30, "only {checked} formatted cases");
    assert!(
        failed.is_empty(),
        "{} cases fail:\n{}",
        failed.len(),
        failed.join("\n")
    );
}

#[test]
fn a_separator_must_not_add_text_to_a_block_that_keeps_newlines() {
    for mark in ["|+", ">+", "f|+", "f>+"] {
        for lines in ["", "        keep\n", "        keep\n\n"] {
            for source in [
                format!(
                    "exec \"a\":\n    note: {mark}    # keep\n{lines}exec \"b\":\n    note: |\n        text\n"
                ),
                format!(
                    "defaults for exec:\n    data: {mark}    # keep\n{lines}param user: string\n"
                ),
            ] {
                assert_eq!(format_ok(&source), source);
            }
        }
    }
}

#[test]
fn step_spacing_follows_the_canonical_layout_including_prefixes() {
    let input = r#"group "a" as first:
    concurrency: 2
    steps:
        message "a"
# A prefix property is part of the second step.
@[title]: "Write"
exec "b":
    a: 1
    b: 2
    c: 3
    d: 4
message "c":
    when: ready
group "d":
    steps:
        exec "d"
match x:
    true: exec "e"
"#;
    let expected = input
        .replace("\n# A prefix", "\n\n# A prefix")
        .replace("\nmessage \"c\":", "\n\nmessage \"c\":")
        .replace("\ngroup \"d\":", "\n\ngroup \"d\":")
        .replace("\nmatch x:", "\n\nmatch x:");
    assert_eq!(format_ok(input), expected);
    assert_eq!(format_ok(&expected), expected);
}

#[test]
fn formatting_twice_changes_nothing() {
    let path = rcl_spec::dir().join("conformance/syntax/slice1.yaml");
    let cases = rcl_conformance::syntax_cases(&path).expect("the cases of slice 1");
    let mut failed = Vec::new();
    for case in cases.iter().filter(|c| c.error.is_none()) {
        let once = format_ok(&case.source);
        match format("main.rcl", once.as_bytes()) {
            Ok(twice) if twice == once => {}
            Ok(twice) => failed.push(format!("{}:\n once {once:?}\ntwice {twice:?}", case.name)),
            Err(d) => failed.push(format!("{}: {once:?} does not parse: {d:?}", case.name)),
        }
    }
    assert!(
        failed.is_empty(),
        "{} cases fail:\n{}",
        failed.len(),
        failed.join("\n")
    );
}

#[test]
fn header_guards_keep_comments_and_wrap_only_the_tail() {
    let source = "exec  [\"echo\",note]  as x  when note has value: # do this\n  # In the app.\n  workdir:\"app\"\n";
    let expected = "exec [\"echo\", note] as x when note has value:    # do this\n    # In the app.\n    workdir: \"app\"\n";
    assert_eq!(format_ok(source), expected);
    assert_eq!(format_ok(expected), expected);
    let arg = "a".repeat(75);
    let long = format!("exec \"{arg}\" as a when ok, workdir: \"app\"\n");
    let wrapped = format!("exec \"{arg}\" as a when ok:\n    workdir: \"app\"\n");
    assert_eq!(format_ok(&long), wrapped);
    assert_eq!(format_ok(&wrapped), wrapped);
    let property = "message \"ready\", when: enabled    # keep\n";
    assert_eq!(format_ok(property), property);
}

/// The tree of a source with its spans removed, to compare a source with
/// its formatted text.
fn tree(source: &str) -> String {
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    assert_eq!(parsed.diagnostics, [], "{source}");
    let text = format!("{:?}", parsed.file);
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some(at) = rest.find("Span {") {
        out.push_str(&rest[..at]);
        let end = rest[at..].find('}').expect("the end of a span");
        rest = &rest[at + end + 1..];
    }
    out.push_str(rest);
    out
}

#[test]
fn inline_properties_get_canonical_commas() {
    let rows = [
        (
            "deploy host: server release: tag\n",
            "deploy host: server, release: tag\n",
        ),
        (
            "deploy, host: server , release: tag\n",
            "deploy host: server, release: tag\n",
        ),
        ("deploy ,host: server\n", "deploy host: server\n"),
        (
            "deploy server release: tag\n",
            "deploy server, release: tag\n",
        ),
        (
            "deploy as job host: server\n",
            "deploy as job, host: server\n",
        ),
        (
            "deploy when enabled host: server\n",
            "deploy when enabled, host: server\n",
        ),
        (
            "exec \"ls\" as listing when enabled readOnly: true workdir: \"/tmp\"\n",
            "exec \"ls\" as listing when enabled, readOnly: true, workdir: \"/tmp\"\n",
        ),
        (
            "exec \"echo $server\" each: i, server in servers concurrency: 2\n",
            "exec \"echo $server\", each: i, server in servers, concurrency: 2\n",
        ),
        ("deploy a: b and: c or: d\n", "deploy a: b, and: c, or: d\n"),
        (
            "deploy host: resolve(name,region: region) release: tag\n",
            "deploy host: resolve(name, region: region), release: tag\n",
        ),
        (
            "deploy host: server release: tag    # note\n",
            "deploy host: server, release: tag    # note\n",
        ),
        (
            "match os:\n    \"linux\": deploy host: server release: tag\n",
            "match os:\n    \"linux\": deploy host: server, release: tag\n",
        ),
        (
            "deploy server:\n    release: tag\n",
            "deploy server:\n    release: tag\n",
        ),
    ];
    for (source, want) in rows {
        let once = format_ok(source);
        assert_eq!(once, want, "{source}");
        assert_eq!(format_ok(&once), once, "{source}: twice");
        assert_eq!(tree(source), tree(&once), "{source}");
    }
    // Expanding keeps the order of the properties: four of them, or a line
    // longer than 100 columns.
    let arg = "a".repeat(70);
    for (source, want) in [
        (
            "deploy a: 1 b: 2 c: 3 d: 4\n".to_owned(),
            "deploy:\n    a: 1\n    b: 2\n    c: 3\n    d: 4\n".to_owned(),
        ),
        (
            format!("exec \"{arg}\" host: server release: tag\n"),
            format!("exec \"{arg}\":\n    host: server\n    release: tag\n"),
        ),
    ] {
        assert_eq!(format_ok(&source), want, "{source}");
        assert_eq!(format_ok(&want), want, "{source}: twice");
    }
    // The formatter does not repair a key glued to the value before it.
    let errors = format("main.rcl", b"deploy host: f(x)release: tag\n").expect_err("an error");
    assert_eq!(errors[0].code.to_string(), "RCL1101");
    assert_eq!(errors[0].position.column, 18);
}

#[test]
fn directives_and_prefixes_stay_with_their_owner() {
    for (source, want) in [
        // Entries of params and values blocks take directives.
        (
            "params:\n    ## Legacy.\n    @build(arch):\"arm64\"\n    legacy: bool = false\nvalues:\n    @nolint(hardcoded-path):'fixed'\n    dir: \"/etc\"\n    other: 1\n",
            "params:\n    ## Legacy.\n    @build(arch): \"arm64\"\n    legacy: bool = false\nvalues:\n    @nolint(hardcoded-path): 'fixed'\n    dir: \"/etc\"\n    other: 1\n",
        ),
        // The empty line between declarations stands before the directives.
        (
            "import \"./lib.rcl\" as lib\n@build(os): \"linux\"\ntemplate motd:\n    text: \"hi\"\n",
            "import \"./lib.rcl\" as lib\n\n@build(os): \"linux\"\ntemplate motd:\n    text: \"hi\"\n",
        ),
        // Comments in the block of a prefix stay in it.
        (
            "@[policy]:    # the policy\n    # first\n    timeout: 30s\n    attempts: 3   # three\nexec \"make\"\n",
            "@[policy]:    # the policy\n    # first\n    timeout: 30s\n    attempts: 3    # three\nexec \"make\"\n",
        ),
        // A line break that does not follow the parenthesis keeps one line.
        (
            "@nolint(rule1,\n        rule2): \"r\"\nexec \"y\"\n",
            "@nolint(rule1, rule2): \"r\"\nexec \"y\"\n",
        ),
        // Prefixes in a case and in a hook keep the indentation of the owner.
        (
            "match os:\n    \"linux\":\n        @[env.A]:  \"1\"\n        exec \"x\"\n    else:\n        message \"no\"\nexec \"make\":\n    on failure:\n        @[when]:verbose\n        message \"x\"\n",
            "match os:\n    \"linux\":\n        @[env.A]: \"1\"\n        exec \"x\"\n    else:\n        message \"no\"\n\nexec \"make\":\n    on failure:\n        @[when]: verbose\n        message \"x\"\n",
        ),
        // Prefix properties count toward no limit of the line.
        (
            "@[env.A]: \"1\"\n@[env.B]: \"2\"\nexec \"make\", workdir: \"/src\", readOnly: true, timeout: 1s\n",
            "@[env.A]: \"1\"\n@[env.B]: \"2\"\nexec \"make\", workdir: \"/src\", readOnly: true, timeout: 1s\n",
        ),
        // A comment before a one-line prefix does not make its step a block.
        (
            "# note\n@[env]: A: \"1\"\nexec \"one\"\nexec:\n    cmd: [\"two\"]\n",
            "# note\n@[env]: A: \"1\"\nexec \"one\"\nexec:\n    cmd: [\"two\"]\n",
        ),
        (
            "# note\n@[env.A]: \"1\"\nexec \"one\"\nexec:\n    cmd: [\"two\"]\n",
            "# note\n@[env.A]: \"1\"\nexec \"one\"\nexec:\n    cmd: [\"two\"]\n",
        ),
        // A block literal and a list keep their lines.
        (
            "@[stdin]: |\n    first\n@[cmd]: [\n    \"a\",\n    \"b\",\n]\nexec as copy\nexec \"next\"\n",
            "@[stdin]: |\n    first\n@[cmd]: [\n    \"a\",\n    \"b\",\n]\nexec as copy\nexec \"next\"\n",
        ),
        // The key as is an argument, which the check refuses.
        (
            "@[ as ]:job\nexec \"make\"\n",
            "@[as]: job\nexec \"make\"\n",
        ),
    ] {
        let once = format_ok(source);
        assert_eq!(once, want, "{source}");
        assert_eq!(format_ok(&once), once, "{source}: twice");
        assert_eq!(tree(source), tree(&once), "{source}");
    }
}

#[test]
fn keep_layout_independently_for_each_block_and_optional_spelling() {
    for source in [
        "exec \"git status\", readOnly: true\n",
        "exec \"git status\":\n    readOnly: true\n",
        "target.exec \"git status\":\n    description: \"Check\"\n    readOnly: true\n",
        "import \"std/apt\" as apt\n",
        "defaults for exec:\n    readOnly: true\n",
        "values:\n    env: home: path\n    app:\n        name: program\n",
        "values: app: name, id: version\n",
        "deploy \"app\", config.host: server, config.port: 22\n",
        "deploy \"app\":\n    config.host: server    # Keep together.\n    config.port: 22\n",
        "deploy \"app\":\n    config:\n        host: server\n        details: port: 22, secure: true\n",
        "deploy \"app\":\n    config.host:\n        port: 22\n",
        "output:\n    one.name: name\n    one.age: age\n    two:\n        name: name\n",
        "match mode:\n    1: message \"first\"\n    2:\n        message \"second\"\n",
    ] {
        let once = format_ok(source);
        assert_eq!(once, source, "{source}");
        assert_eq!(format_ok(&once), source);
    }
}

#[test]
fn keep_layout_counts_the_formatted_comment_and_each_dotted_key() {
    for (prefix, block) in [
        (
            "exec \"x\", readOnly: true",
            "exec \"x\":\n    readOnly: true",
        ),
        ("values: x: 1", "values:\n    x: 1"),
        (
            "defaults for exec: readOnly: true",
            "defaults for exec:\n    readOnly: true",
        ),
    ] {
        let extra = "a".repeat(100 - prefix.len() - 6);
        let line = format!("{prefix}    # {extra}\n");
        assert_eq!(format_ok(&line), line);
        let over = format!("{prefix} # {extra}x\n");
        let wrapped = format!("{block}    # {extra}x\n");
        assert_eq!(format_ok(&over), wrapped);
        assert_eq!(format_ok(&wrapped), wrapped);
    }
    let long = "deploy a.b: 1, a.c: 2, a.d: 3, a.e: 4\n";
    let block = "deploy:\n    a.b: 1\n    a.c: 2\n    a.d: 3\n    a.e: 4\n";
    assert_eq!(format_ok(long), block);
    assert_eq!(format_ok(block), block);
}

#[test]
fn comments_are_kept() {
    let rows = [
        (
            "a comment inside an inline argument is printed once",
            "ul b:[#\n#e\n]\n\n##\nU#&\n",
            "ul:\n    b: [    #\n        #e\n    ]\n\n##\nU    #&\n",
        ),
        (
            "a comment inside a binding stays in its list",
            "values:b:[# list\n 1]\n",
            "values:\n    b: [    # list\n        1,\n    ]\n",
        ),
        (
            "a comment inside a field stays in its list",
            "ul:\n    a:b:[# list\n     1]\n",
            "ul:\n    a:\n        b: [    # list\n            1,\n        ]\n",
        ),
        (
            "a trailing comment follows the last property after expansion",
            "ul b:1,c:2,d:3,f:4 # end\n",
            "ul:\n    b: 1\n    c: 2\n    d: 3\n    f: 4    # end\n",
        ),
        (
            "a comment immediately after a colon belongs to the head",
            "values : # head\n    a: 2\n",
            "values:    # head\n    a: 2\n",
        ),
        (
            "a comment at the end of a line",
            "exec  \"a\"   # why\n",
            "exec \"a\"    # why\n",
        ),
        (
            "a comment line after a block stays in it",
            "exec \"a\":\n    when: b\n    # last\nexec \"c\"\n",
            "exec \"a\":\n    when: b\n    # last\nexec \"c\"\n",
        ),
        (
            "a comment line after a block, not indented for it",
            "exec \"a\":\n    when: b\n# next\nexec \"c\"\n",
            "exec \"a\":\n    when: b\n# next\nexec \"c\"\n",
        ),
        (
            "a comment at the end of a property line keeps the block",
            "exec \"a\":\n    when: b # why\n",
            "exec \"a\":\n    when: b    # why\n",
        ),
        (
            "a comment at the end of a head line keeps the block",
            "exec \"a\": # why\n    when: b\n",
            "exec \"a\":    # why\n    when: b\n",
        ),
        (
            "a trailing comment follows the list element and its comma",
            "values:\n    a: [1,   # one  \r\n        2]\n",
            "values:\n    a: [\n        1,    # one\n        2,\n    ]\n",
        ),
        (
            "a comment after the comma of a commented element has its own line",
            "exec [\"a\"  # one\n,    # two\n    \"b\"  # three\n    # four\n    ,  # five\n]\n",
            "exec [\n    \"a\",    # one\n    # two\n    \"b\",    # three\n    # four\n    # five\n]\n",
        ),
        (
            "two comments around a comma of a directive",
            "@nolint(a  # one\n,  # two\nb): \"r\"\nexec \"x\"\n",
            "@nolint(\n    a,    # one\n    # two\n    b,\n): \"r\"\nexec \"x\"\n",
        ),
        (
            "a step without properties with a comment inside",
            "c [#,\n]\n",
            "c [    #,\n]\n",
        ),
        (
            "a head with a comment inside",
            "exec [\"a\", # one\n  \"b\"]:\n    when: c\n",
            "exec [\n    \"a\",    # one\n    \"b\",\n]:\n    when: c\n",
        ),
        (
            "a comment before a description stays with the property",
            "exec \"a\":\n    # why\n    description: \"A\"\n    when: b\n",
            "exec \"a\":\n    # why\n    description: \"A\"\n    when: b\n",
        ),
        (
            "a description with only a comment stays a property",
            "exec \"a\":\n    # why\n    description: \"A\"\n",
            "exec \"a\":\n    # why\n    description: \"A\"\n",
        ),
        (
            "a comment line at the end of the file",
            "exec \"a\"\n\n\n# end\n",
            "exec \"a\"\n\n# end\n",
        ),
        (
            "comment lines in a block of fields",
            "exec \"a\":\n    env:\n        A: \"1\"\n            # deeper\n        B: \"2\"\n    # after env\n",
            "exec \"a\":\n    env:\n        A: \"1\"\n        # deeper\n        B: \"2\"\n    # after env\n",
        ),
        ("a file of comments", "# a\n\n\n## b\n", "# a\n\n## b\n"),
    ];
    for (name, source, want) in rows {
        let once = format_ok(source);
        assert_eq!(once, want, "{name}");
        assert_eq!(format_ok(&once), once, "{name}: twice");
    }
}

#[test]
fn comment_separators_do_not_change_literal_text() {
    let source = "param name: string = \" # tag\"# default  \n\nmessage name # note\n";
    let want = "param name: string = \" # tag\"    # default\n\nmessage name    # note\n";
    assert_eq!(format_ok(source), want);
    assert_eq!(format_ok(want), want);
}

#[test]
fn a_file_with_an_error_is_not_formatted() {
    let errors = format("main.rcl", b"exec \"a\" \"b\"\n").expect_err("an error");
    assert_eq!(errors[0].code.to_string(), "RCL1101");
}

#[test]
fn keys_are_printed_as_written() {
    // Each row: a source and its formatted text.
    let rows = [
        (
            "exec \"a\":\n    env: \"A$b\": \"1\", 'C': \"2\", \"$(d)_E\": \"3\"\n",
            "exec \"a\":\n    env: \"A$b\": \"1\", 'C': \"2\", \"$(d)_E\": \"3\"\n",
        ),
        (
            "exec \"a\":\n    env:\n        \"$(d.e)\":   \"1\"\n        \"F\": \"2\"\n        \"$(g)\": \"3\"\n        h: \"4\"\n",
            "exec \"a\":\n    env:\n        \"$(d.e)\": \"1\"\n        \"F\": \"2\"\n        \"$(g)\": \"3\"\n        h: \"4\"\n",
        ),
        (
            "exec \"a\":\n    env:\n        \"$(d.e)\": \"1\"\n    workdir: \"/\"\n",
            "exec \"a\":\n    env:\n        \"$(d.e)\": \"1\"\n    workdir: \"/\"\n",
        ),
    ];
    for (source, want) in rows {
        assert_eq!(format_ok(source), want, "{source:?}");
    }
}

#[test]
fn record_fields_and_embedded_types_keep_comments_and_empty_lines() {
    let source = "type Pair [ A,B, ] : # header\n  embed mod.Base [ A ] # base\n  # optional\n  embed ? : B ?\n\n  values : int=1+2\nparams:\n  embed Pair [ string,bool ]\n  primary: string\n";
    let want = "type Pair[A, B]:    # header\n    embed mod.Base[A]    # base\n    # optional\n    embed?: B?\n\n    values: int = 1 + 2\n\nparams:\n    embed Pair[string, bool]\n    primary: string\n";
    assert_eq!(format_ok(source), want);
    assert_eq!(format_ok(want), want);
}

#[test]
fn formatted_parameters_keep_blocks_comments_and_nested_types() {
    let source = "params : # group\n  ## Names\n  primary   host:list [ string , ] # names\n  tags: map[ list[int?], ]?\nparams:\n  primary:string\nparam count:int=3\noutput:list[string]=host\n";
    let want = "params:    # group\n    ## Names\n    primary host: list[string]    # names\n    tags: map[list[int?]]?\nparams:\n    primary: string\nparam count: int = 3\noutput: list[string] = host\n";
    let once = format_ok(source);
    assert_eq!(once, want);
    assert_eq!(format_ok(&once), once);
    assert_eq!(
        format_ok("primary param value: int\noutput:args.value\n"),
        "primary param value: int\noutput: args.value\n"
    );
}

#[test]
fn session_settings_keep_comments_and_their_written_layout() {
    let source = r#"session target: host

sessions:
    here: local
    admin: sudo via: target
    db: ssh:
        host: "db"
        port: 22
    # Retain this session's settings.
    service: sudo:    # service user
        via: db
        user: "worker"    # local account
"#;
    let want = source;
    let seed = include_str!("../../../fuzz/seeds/sessions.rcl");
    assert_eq!(format_ok(seed), seed);
    let once = format_ok(source);
    assert_eq!(once, want);
    assert_eq!(format_ok(&once), once);
}

#[test]
fn declarations_keep_literals_and_comments_when_formatted_twice() {
    let source = r#"import "./lib.rcl" as lib  # module
import 'std/apt' as pkg
## A file
resources :
  notice : text "./notice"
template  greeting returns  string: # text
  param  name : string="world"
  section lines:
    each: key,value in ["a","b"]
    when : true
    separator:", "
    text: "$value"
  text: "Hello, $name!"
test 'example' :
  template : lib . greeting
  input: name:"Ada"
  expect:"Hello, Ada!" # expected
"#;
    let want = r#"import "./lib.rcl" as lib    # module
import 'std/apt' as pkg

## A file
resources:
    notice: text "./notice"

template greeting returns string:    # text
    param name: string = "world"
    section lines:
        each: key, value in ["a", "b"]
        when: true
        separator: ", "
        text: "$value"
    text: "Hello, $name!"

test 'example':
    template: lib.greeting
    input: name: "Ada"
    expect: "Hello, Ada!"    # expected
"#;
    assert_eq!(format_ok(source), want);
    assert_eq!(format_ok(want), want);
}

#[test]
fn pipeline_continuations_keep_stages_and_comments() {
    let input = "output: data # data\n  |> trim # first\n\n  # then\n    |>json.decode[ list [string]] |> reverse()\n  |>take(\n  2)\n";
    let want = "output: data    # data\n    |> trim    # first\n\n    # then\n    |> json.decode[list[string]] |> reverse()\n    |> take(\n        2,\n    )\n";
    assert_eq!(format_ok(input), want);
    assert_eq!(format_ok(want), want);
    let more = "output: x\n    |> trim |> take(\n        2,\n    )\n";
    assert_eq!(format_ok(more), more);
    let nested = "output: (raw |> decode[Item])[0].value\n";
    assert_eq!(format_ok(nested), nested);
}

#[test]
fn operators_keep_unary_signs_and_parentheses() {
    for (input, want) in [
        ("-(a+b)- - c%2/ 4", "-(a + b) - -c % 2 / 4"),
        ("b if x<=y else a??d??e", "b if x <= y else a ?? d ?? e"),
        (
            "not a not  in[1,2] and x>0",
            "not a not in [1, 2] and x > 0",
        ),
        ("n is list[ map[ string? ] ] ?", "n is list[map[string?]]?"),
        (
            "x is missing or y has   value",
            "x is missing or y has value",
        ),
        (
            "x is null or args.y is present",
            "x is null or args.y is present",
        ),
        ("a>=b or c<d", "a >= b or c < d"),
    ] {
        let formatted = format_ok(&format!("output: {input}\n"));
        assert_eq!(formatted, format!("output: {want}\n"));
        assert_eq!(format_ok(&formatted), formatted);
    }
}

#[test]
fn calls_can_mix_named_arguments_with_indexes_and_multiplication() {
    let source = r#"template times:
    param x: string
    text: render (
        greet , name : parse[int] ( x )*2 ,)
output: json.decode [list[ string ]](input)[0]
"#;
    let expected = r#"template times:
    param x: string
    text: render(
        greet,
        name: parse[int](x) * 2,
    )
output: json.decode[list[string]](input)[0]
"#;
    let formatted = format_ok(source);
    assert_eq!(formatted, expected);
    assert_eq!(format_ok(&formatted), formatted);
}

#[test]
fn nested_arguments_keep_comments_once_and_in_order() {
    let source = r#"message render(greeting, # template
        name: join(["a", # first
        "b"
        ], ", "),
        # last
        size: 2)
"#;
    let want = r#"message render(
    greeting,    # template
    name: join(
        [
            "a",    # first
            "b",
        ],
        ", ",
    ),
    # last
    size: 2,
)
"#;
    assert_eq!(format_ok(source), want);
    assert_eq!(format_ok(want), want);
    assert_eq!(format_ok("output: f(x,\n y,)\n"), "output: f(x, y)\n");
}

#[test]
fn formatting_a_computed_key_does_not_accumulate_indentation() {
    let source = "s:\n    ece:\"$(t)\":js\n # r";
    let once = format_ok(source);
    assert!(once.contains("\"$(t)\": js"), "{once:?}");
    assert_eq!(format_ok(&once), once);
}

#[test]
fn comprehension_round_trips_keep_layout_and_comment_owners() {
    for s in [
        "output: [x if x > 0 else 0 for x in xs when x != 1]\n",
        "output: [[s.name for s in row] for row in rows]\n",
        "message join([s.name for s in servers when s.enabled], \", \")\n",
        "output: [\n    n + 1    # project\n    for n in xs    # source\n    # filter\n    when n > 0\n]\n",
        "output: [\n    [\n        n\n        for n in row\n    ]\n    for row in rows\n]\n",
    ] {
        let formatted = format_ok(s);
        assert_eq!(formatted, s);
        assert_eq!(format_ok(&formatted), s);
    }
    let s = "output: [n+1 for n in xs when n>0]\n";
    assert_eq!(format_ok(s), "output: [n + 1 for n in xs when n > 0]\n");
}

#[test]
fn collect_is_formatted_and_idempotent() {
    let source = "output: collect\n  each:i,x in items\n  when:x!=0\n  key:str(i)\n  item:x\n";
    let want = "output: collect\n    each: i, x in items\n    when: x != 0\n    key: str(i)\n    item: x\n";
    assert_eq!(format_ok(source), want);
    assert_eq!(format_ok(want), want);

    let nested = "values:\n  result: collect\n    each: row in rows\n    item: collect\n      each: value in row\n      item: value\n";
    let formatted = format_ok(nested);
    assert_eq!(format_ok(&formatted), formatted);
    assert!(formatted.contains("item: collect\n            each: value in row"));

    let commented =
        "values:\n  result: collect\n    each: x in xs\n    # keep this comment\n    item: x\n";
    let formatted = format_ok(commented);
    assert!(formatted.contains("# keep this comment"));
    assert_eq!(format_ok(&formatted), formatted);

    let multiline = "output: collect\n  each: x in [\n    1,\n  ]\n  when: [\n    true,\n  ][0]\n  key: join([\n    \"a\",\n  ], \"\")\n  item: x\n";
    let formatted = format_ok(multiline);
    assert_eq!(format_ok(&formatted), formatted);
    assert!(formatted.contains("each: x in [\n        1,\n    ]"));
    assert!(formatted.contains("when: [\n        true,\n    ][0]"));
    assert!(formatted.contains("key: join([\n        \"a\",\n    ], \"\")"));
}

#[test]
fn collect_record_item_is_formatted_and_idempotent() {
    let source = "output: collect\n  each: server in servers\n  item:\n    name:server.name\n    address:server.host\n";
    let want = "output: collect\n    each: server in servers\n    item:\n        name: server.name\n        address: server.host\n";
    assert_eq!(format_ok(source), want);
    assert_eq!(format_ok(want), want);

    let nested = "output: collect\n  each: server in servers\n  item:\n    children:collect\n      each: child in server.children\n      item: child.name\n";
    let formatted = format_ok(nested);
    assert_eq!(format_ok(&formatted), formatted);
    assert!(formatted.contains("children: collect\n            each: child in server.children"));

    let commented = "output: collect\n  each: server in servers\n  item:\n    # keep this field\n    name: server.name\n";
    let formatted = format_ok(commented);
    assert!(formatted.contains("# keep this field"));
    assert_eq!(format_ok(&formatted), formatted);

    let long = "output: collect\n    each: server in servers\n    item: name: \"a long name for a server that makes this line wider than one hundred columns\", address: server.host\n";
    let formatted = format_ok(long);
    assert!(formatted.contains("item:\n        name:"));
    assert_eq!(format_ok(&formatted), formatted);

    let quoted = "output: collect\n    each: server in servers\n    item:\n        \"max-connections\": 100\n";
    assert_eq!(format_ok(quoted), quoted);
}

#[test]
fn nested_fields_use_the_printed_indent_and_keep_comments() {
    // At two spaces the compact form fits. At the canonical four it is too long.
    let text = "a".repeat(78);
    let source = format!("values:\n  server:\n    a: \"{text}\"\n    b: 2\n");
    let once = format_ok(&source);
    assert_eq!(format_ok(&once), once);

    let commented = "output:\n    inner:\n        # One field\n        key: 1\n    last: 2\n";
    assert_eq!(format_ok(commented), commented);
    let map =
        "output: map[map[int]] =\n    \"web\":\n        \"http\": 80\n        \"https\": 443\n";
    let clean = "output: map[map[int]] =\n    \"web\": \"http\": 80, \"https\": 443\n";
    assert_eq!(format_ok(map), map);
    assert_eq!(format_ok(clean), clean);
}

#[test]
fn typed_blocks_keep_the_type_on_the_first_line() {
    for (source, want) in [
        (
            "values:\n  a:map[ int ] :\n   x:1\n   \"b\":2\n",
            "values:\n    a: map[int]:\n        x: 1\n        \"b\": 2\n",
        ),
        (
            "output:map[map[int]]:\n  name:\n    \"a\":1\n    \"b\":2\n",
            "output: map[map[int]]:\n    name:\n        \"a\": 1\n        \"b\": 2\n",
        ),
        (
            "output: map[int]:\n    # Keep me\n    name: 1\n",
            "output: map[int]:\n    # Keep me\n    name: 1\n",
        ),
    ] {
        let once = format_ok(source);
        assert_eq!(once, want);
        assert_eq!(format_ok(&once), once);
    }
}

#[test]
fn hooks_and_handlers_preserve_comments_and_their_own_scope() {
    let before = "param x: int\nhandler h:\n  # local\n  values: n: 1\n  message n\na:\n  on: x\n  on failure: # failed\n    b:\n      always:\n        c\n  always:\n    d\n";
    let after = "param x: int\n\nhandler h:\n    # local\n    values: n: 1\n    message n\na:\n    on: x\n    on failure:    # failed\n        b:\n            always:\n                c\n    always:\n        d\n";
    assert_eq!(format_ok(before), after);
    assert_eq!(format_ok(after), after);
}

#[test]
fn a_declared_operation_is_formatted_like_a_file_with_an_indentation() {
    let before = "operation empty: # a\n  output: 1\n## Unpacks.\n@build(os): \"linux\"\noperation unpack:\n  # first\n  primary param archive:string # path\n  params:\n    ## Where.\n    folder: string=\"/opt\"\n    embed Common\n  secret key: string\n  session db: ssh\n  sessions:\n    here: local\n    web: ssh:\n      host: \"a\"\n  defaults for file: mode: 0o600\n  handler told:\n    message archive\n  values: n: 1\n  file folder, content: archive # last\n  # end\n  output: n\nunpack \"a\"\n";
    let after = "operation empty:    # a\n    output: 1\n## Unpacks.\n@build(os): \"linux\"\noperation unpack:\n    # first\n    primary param archive: string    # path\n    params:\n        ## Where.\n        folder: string = \"/opt\"\n        embed Common\n    secret key: string\n    session db: ssh\n    sessions:\n        here: local\n        web: ssh:\n            host: \"a\"\n\n    defaults for file: mode: 0o600\n\n    handler told:\n        message archive\n    values: n: 1\n    file folder, content: archive    # last\n    # end\n    output: n\nunpack \"a\"\n";
    assert_eq!(format_ok(before), after);
    assert_eq!(format_ok(after), after);
}

#[test]
fn current_target_spelling_stays_in_heads_and_expressions() {
    for source in [
        "target.exec \"uptime\"\n",
        "target.fs.read file\n",
        "target.target.exec name\n",
        "@[title]: \"Checking\"\ntarget.exec cmd, when: ready    # now\n",
        "target.exec target.cmd as check\n",
        "match x:\n    1: target.exec cmd\n",
        "other.target.exec cmd\n",
        "target\n",
        "target.match x\n",
        "target.output x\n",
        "target.false x\n",
    ] {
        assert_eq!(format_ok(source), source);
    }
}

#[test]
fn step_properties_keep_evaluation_order_and_ordinary_argument_names() {
    for (source, want) in [
        (
            "exec \"test\":\n    each: key,value in labels\n    maxFailures: 1\n    notify: [a,b,]\n",
            "exec \"test\":\n    each: key, value in labels\n    maxFailures: 1\n    notify: [a, b]\n",
        ),
        (
            "exec \"test\", policy.timeout: 1m, outputs.id: 2\n",
            "exec \"test\", policy.timeout: 1m, outputs.id: 2\n",
        ),
        (
            "exec \"a\":\n    args:\n        sensitive: 1\n    sensitive: false\n",
            "exec \"a\":\n    args:\n        sensitive: 1\n    sensitive: false\n",
        ),
        (
            "exec \"a\":\n    notify: [\n        a, # after a\n        b\n    ]\n",
            "exec \"a\":\n    notify: [\n        a,    # after a\n        b\n    ]\n",
        ),
        (
            "exec \"a\":\n    policy:\n        timeout: 1m\n        # retry\n        retries: 1\n",
            "exec \"a\":\n    policy:\n        timeout: 1m\n        # retry\n        retries: 1\n",
        ),
        (
            "exec \"a\":\n    each: x in xs\n    when: x == 2\n    notify: y\n    concurrency: 1\n",
            "exec \"a\":\n    each: x in xs\n    when: x == 2\n    notify: y\n    concurrency: 1\n",
        ),
    ] {
        assert_eq!(format_ok(source), want);
        assert_eq!(format_ok(want), want);
    }
}

#[test]
fn repeated_roots_keep_distinct_bindings_instead_of_dotted_paths() {
    for source in [
        "deploy:\n    rows: table\n    rows: name: value\n",
        "deploy:\n    rows: name: value # one\n    rows: name: value, size: 2\n",
        "deploy:\n    rows: name: value\n    rows: table\n",
        "deploy:\n    rows: name: value\n    # separate entry\n    rows: size: 2\n",
        "defaults for deploy:\n    rows: table\n    rows: name: value\n",
        "output:\n    rows: table\n    rows: name: value\n",
        "output:\n    - rows: name: value\n      rows: name: other\n",
        "output: collect\n    each: value in data\n    item:\n        rows: table\n        rows: name: value\n",
        "output:\n    root:\n        rows: table\n        rows: name: value\n",
    ] {
        let once = format_ok(source);
        assert_eq!(once.matches("rows:").count(), 2, "{source} became {once}");
        assert_eq!(
            once.matches("# separate").count(),
            source.matches("# separate").count()
        );
        assert_eq!(once, format_ok(&once));
    }
    let source = "deploy:\n    rows: name: value\n    rows: table\n    config: region: loc\n";
    let printed = format_ok(source);
    assert!(printed.contains("config: region: loc"), "{printed}");
    assert!(printed.find("name: value").unwrap() < printed.find("rows: table").unwrap());
    assert_eq!(printed, format_ok(&printed));
}

#[test]
fn match_values_keep_arm_comments_and_block_indentation() {
    for (source, want) in [
        (
            "output: match x\n    true: # choose one\n        key: \"A\"\n    else: \"B\"\n",
            "output: match x\n    true:    # choose one\n        key: \"A\"\n    else: \"B\"\n",
        ),
        (
            "output: match x\n  - 1,  0: match y\n    \"a\": true\n    else: false\n",
            "output: match x\n    -1, 0: match y\n        \"a\": true\n        else: false\n",
        ),
        (
            "output: match x\n    1:\n        - 1\n        - 2\n    else: []\n",
            "output: match x\n    1:\n        - 1\n        - 2\n    else: []\n",
        ),
    ] {
        let once = format_ok(source);
        assert_eq!(once, want);
        assert_eq!(format_ok(&once), once);
    }
}

#[test]
fn match_cases_use_the_final_width_and_preserve_comments() {
    for (source, want) in [
        (
            "match x:\n  1, - 2:\n    exec \"cmd\":\n      when: ready\n",
            "match x:\n    1, -2:\n        exec \"cmd\":\n            when: ready\n",
        ),
        (
            "match x:\n    1: # first\n        message \"one\"\n",
            "match x:\n    1:    # first\n        message \"one\"\n",
        ),
        (
            "match x:\n    1: message \"one\" # first\n",
            "match x:\n    1: message \"one\"    # first\n",
        ),
        (
            "match x:\n    1:\n        message \"one\"\n        # still in the case\n    else:\n        message \"other\"\n",
            "match x:\n    1:\n        message \"one\"\n        # still in the case\n    else:\n        message \"other\"\n",
        ),
        (
            "match x:\n    1:\n        match y:\n            true:\n                message \"two\"\n",
            "match x:\n    1:\n        match y:\n            true:\n                message \"two\"\n",
        ),
    ] {
        assert_eq!(format_ok(source), want);
        assert_eq!(format_ok(want), want);
    }
    for width in [100, 101] {
        let content = "é".repeat(width - "    1: message \"\"".len());
        let line = format!("match x:\n    1: message \"{content}\"\n");
        let block = format!("match x:\n    1:\n        message \"{content}\"\n");
        let want = if width == 100 { &line } else { &block };
        assert_eq!(&format_ok(&line), want);
        assert_eq!(format_ok(&block), block);
    }
}

#[test]
fn defaults_keep_their_scope_comments_and_block_values() {
    for source in [
        "defaults for exec:\n    workdir: |-\n",
        "defaults for exec:\n    # Use the project root\n    workdir: \".\"\n",
        "defaults for exec:\n    cmd:\n        - \"echo\"\n        - \"done\"\n",
        "defaults for net.get, net.put: config.server.port: 80\n",
        "defaults: policy.timeout: 30m\n",
        "defaults for exec: readOnly: true\n\nexec \"hostname\"\n",
    ] {
        let once = format_ok(source);
        assert_eq!(once, source);
        assert_eq!(format_ok(&once), once);
    }
}

#[test]
fn shared_dotted_prefixes_keep_the_last_fields_comment_on_reformatting() {
    for source in [
        "put:\n    a.b.c: key: x.y\n    a.b.c: z # last\n",
        "put:\n    a.b.c: key: x.y\n    a.b.d: z # last\n",
        "put:\n    a.b.c: 1\n    a.b.d: 2 # last\n",
    ] {
        let once = format_ok(source);
        assert!(once.ends_with("    # last\n"), "{once}");
        assert_eq!(format_ok(&once), once, "{source}");
    }
}

#[test]
fn forward_keeps_its_place_and_distinguishes_a_field_with_the_same_name() {
    for (source, expected) in [
        (
            "values:\n  x: T:\n    port:1\n    forward config.server only [ host,port, ]\n    forward: 2\n",
            "values:\n    x: T:\n        port: 1\n        forward config.server only [host, port]\n        forward: 2\n",
        ),
        (
            "values:\n    x: T:\n        forward source except [ tag ]\n",
            "values:\n    x: T:\n        forward source except [tag]\n",
        ),
        (
            "values:\n    x: T:\n        # resolved settings\n        forward config.server # low priority\n        port: 443\n",
            "values:\n    x: T:\n        # resolved settings\n        forward config.server    # low priority\n        port: 443\n",
        ),
        (
            "values:\n    x: T:\n        forward config.server only [\n          tag,port,\n        ]\n",
            "values:\n    x: T:\n        forward config.server only [\n            tag,\n            port,\n        ]\n",
        ),
        (
            "deploy \"web\",forward  params only [ a ],when: ready\n",
            "deploy \"web\", forward params only [a], when: ready\n",
        ),
        (
            "deploy, forward params only [\n  a,  # why\n  b\n], c: 1\n",
            "deploy:\n    forward params only [\n        a,    # why\n        b,\n    ]\n    c: 1\n",
        ),
        // Braces take a forward as they take a field, in its place.
        (
            "output: f(T {port: 1,forward  s except [ a ], tag})\n",
            "output: f(T {port: 1, forward s except [a], tag})\n",
        ),
        (
            "values:\n    x: T {\n        tag\n        forward s  # low priority\n    }\n",
            "values:\n    x: T:\n        tag\n        forward s    # low priority\n",
        ),
        (
            "output: f(T {\n    # settings\n    forward s only [\n    a,\n    ]\n})\n",
            "output: f(\n    T {\n        # settings\n        forward s only [\n            a,\n        ]\n    },\n)\n",
        ),
    ] {
        let formatted = format_ok(source);
        assert_eq!(formatted, expected);
        assert_eq!(format_ok(&formatted), formatted);
    }
}

#[test]
fn dotted_keys_keep_comments_quoted_names_and_grouped_prefixes() {
    for (source, want) in [
        (
            "output:\r\n    note: >\r\n        abc   \r\n           # data  \r\n    # comment  \r\n",
            "output:\n    note: >\n        abc   \n           # data  \n    # comment\n",
        ),
        (
            "deploy:\r\n    config:\r\n        note: > # title\r\n            abc    \r\n               # data   \r\n        # comment   \r\n",
            "deploy:\n    config:\n        note: >    # title\n            abc    \n               # data   \n        # comment\n",
        ),
        (
            "deploy:\n   long.section.key: # keep\n       - \"ok\"\n",
            "deploy:\n    long.section.key:    # keep\n        - \"ok\"\n",
        ),
        (
            "values:\n    servers:\n        - name: \"web\"\n          info:\n              port: 80\n              # port note\n",
            "values:\n    servers:\n        - name: \"web\"\n          info:\n              port: 80\n              # port note\n",
        ),
        (
            "output:\n    info:\n        port: 80\n        # port note\n",
            "output:\n    info:\n        port: 80\n        # port note\n",
        ),
        (
            "values:\n  config:\n    a: 1\n    b: 2\n       # nested\n",
            "values:\n    config:\n        a: 1\n        b: 2\n        # nested\n",
        ),
        (
            "deploy:\n a.b:\n      rows: value\n       # nested\n",
            "deploy:\n    a.b:\n        rows: value\n        # nested\n",
        ),
        ("deploy x.a.b: 1, x.a.c: 2\n", "deploy x.a.b: 1, x.a.c: 2\n"),
        (
            "deploy:\n    x:\n        # comment\n        y: 1\n",
            "deploy:\n    x:\n        # comment\n        y: 1\n",
        ),
        (
            "deploy:\n    x.a: 1\n    # note\n    x.b: 2\n",
            "deploy:\n    x.a: 1\n    # note\n    x.b: 2\n",
        ),
        (
            "output:\n    a:\n        b:\n            c: 1\n    \"a.b\": 2\n",
            "output:\n    a:\n        b:\n            c: 1\n    \"a.b\": 2\n",
        ),
        (
            "values:\n    a:\n        b: 1\n",
            "values:\n    a:\n        b: 1\n",
        ),
    ] {
        let once = format_ok(source);
        assert_eq!(once, want, "{source}");
        assert_eq!(format_ok(&once), once, "{source}");
    }
}

#[test]
fn record_fields_preserve_comments_and_the_scalar_boundary() {
    for (source, want) in [
        ("output: {name,port:x}\n", "output: {name, port: x}\n"),
        (
            "output: {\n name, # service\n port:x,\n}\n",
            "output:\n    name    # service\n    port: x\n",
        ),
        ("output: {name}\n", "output: {name}\n"),
        (
            "output:\n    # service\n    name # copy\n",
            "output:\n    # service\n    name: name    # copy\n",
        ),
        (
            "output:\n    entry:\n        # service\n        name # copy\n    spare: {name}\n",
            "output:\n    entry:\n        # service\n        name: name    # copy\n    spare: {name}\n",
        ),
        (
            "output:\n    -\n        name\n        port:x\n    - name\n",
            "output:\n    -\n        name\n        port: x\n    - name\n",
        ),
        (
            "output: {name,\n    port: x}\n",
            "output: {name, port: x}\n",
        ),
        ("output: {}\n", "output: {}\n"),
    ] {
        let once = format_ok(source);
        assert_eq!(once, want, "{source}");
        assert_eq!(format_ok(&once), once, "{source}");
    }
}

#[test]
fn block_lists_are_stable_in_arguments_collections_and_nested_values() {
    for source in [
        "exec:\n    cmd:\n        - \"echo\"\n        - \"a\"\n",
        "output: collect\n    each: x in [1]\n    item:\n        - x\n        - x + 1\n",
        "output:\n    -\n        - 1\n        - 2\n    - [3]\n",
        "output:\n    - name: \"test\"\n      # comment\n      port: 80\n",
        "output:\n    - name: |\n          text\n      label: 1\n",
    ] {
        let once = format_ok(source);
        assert_eq!(once, source);
        assert_eq!(format_ok(&once), once);
    }
}

#[test]
fn secrets_using_and_sensitive_keep_their_place() {
    for (source, want) in [
        // A secret has no kind of its own: no empty line is forced around it.
        (
            "param host: string\nsecret   token :string\n@build(os): \"linux\"\nsecret key: bytes\nexec \"x\"\n",
            "param host: string\nsecret token: string\n@build(os): \"linux\"\nsecret key: bytes\nexec \"x\"\n",
        ),
        // using and sensitive stand in a block, on a line and in a prefix.
        (
            "deploy:\n    using:\n        token:token\n    sensitive:true\n",
            "deploy:\n    using:\n        token: token\n    sensitive: true\n",
        ),
        (
            "deploy using.token: token sensitive: [\"output\"]\n",
            "deploy using.token: token, sensitive: [\"output\"]\n",
        ),
        (
            "@[sensitive]:false\n@[using.token]: token\ndeploy\n",
            "@[sensitive]: false\n@[using.token]: token\ndeploy\n",
        ),
    ] {
        let once = format_ok(source);
        assert_eq!(once, want, "{source:?}");
        assert_eq!(format_ok(&once), once, "{source:?}");
    }
}

#[test]
fn braces_over_several_lines_have_no_commas_and_typed_ones_become_a_block() {
    for (source, want) in [
        // After a key in a block, after output and after = of a typed output.
        (
            "output: Server {\n  host: \"a\",\n  port\n}\n",
            "output: Server:\n    host: \"a\"\n    port\n",
        ),
        (
            "output: Named = Server {\n  host\n}\n",
            "output: Named = Server:\n    host: host\n",
        ),
        (
            "deploy:\n    server: Server {\n        host: \"a\"\n    }\n    retries: 3\n",
            "deploy:\n    server: Server:\n        host: \"a\"\n    retries: 3\n",
        ),
        (
            "@[server]: Server {\n    host: \"a\"\n}\ndeploy\n",
            "@[server]: Server:\n    host: \"a\"\ndeploy\n",
        ),
        (
            "defaults for deploy:\n    server: Server {\n        host: \"a\"\n    }\n",
            "defaults for deploy:\n    server: Server:\n        host: \"a\"\n",
        ),
        (
            "output: match x\n    1: Server {\n        host: \"a\"\n    }\n    else: Server {}\n",
            "output: match x\n    1: Server:\n        host: \"a\"\n    else: Server {}\n",
        ),
        (
            "output: collect\n    each: x in xs\n    item: Server {\n        host: x\n    }\n",
            "output: collect\n    each: x in xs\n    item: Server:\n        host: x\n",
        ),
        (
            "output:\n    - web: Server {\n        host: \"a\"\n      }\n      port: 1\n",
            "output:\n    - web: Server:\n          host: \"a\"\n      port: 1\n",
        ),
        // A generic type and an alias of a module.
        (
            "output: lib.Page[int] {\n    items: [1]\n}\n",
            "output: lib.Page[int]:\n    items: [1]\n",
        ),
        // A nested literal follows the same rule, and one on a line stays.
        (
            "output: A {\n    b: B {\n        c: 1\n    }\n    d: D {e: 1,\n        f: 2}\n    g: {\n        h: 1,\n        i: 2,\n    }\n}\n",
            "output: A:\n    b: B:\n        c: 1\n    d: D {e: 1, f: 2}\n    g:\n        h: 1\n        i: 2\n",
        ),
        // Everywhere else the braces stay.
        (
            "output:\n    - Server {\n        host: \"a\",\n      }\n",
            "output:\n    - Server {\n        host: \"a\"\n    }\n",
        ),
        (
            "output: [Server {\n    host: \"a\"\n}, 1]\n",
            "output: [Server {\n    host: \"a\"\n}, 1]\n",
        ),
        (
            "deploy Server {\n    host: \"a\",\n}\n",
            "deploy Server {\n    host: \"a\"\n}\n",
        ),
        (
            "param server: Server = Server {\n    host: \"a\",\n}\n",
            "param server: Server = Server {\n    host: \"a\"\n}\n",
        ),
        (
            "type T:\n    server: Server = Server {\n        host: \"a\",\n    }\n",
            "type T:\n    server: Server = Server {\n        host: \"a\"\n    }\n",
        ),
        (
            "deploy:\n    title: T {\n        a: 1,\n    }\n",
            "deploy:\n    title: T {\n        a: 1\n    }\n",
        ),
        (
            "deploy \"x\", server: Server {\n    host: \"a\"  # why\n}, force: true\n",
            "deploy \"x\", server: Server {\n    host: \"a\"    # why\n}, force: true\n",
        ),
        (
            "output: Limits {\n    # nothing yet\n}\n",
            "output: Limits {\n    # nothing yet\n}\n",
        ),
        // The rule reads no types, also not one that takes no braces.
        (
            "output: map[int] {\n    a: 1,\n}\n",
            "output: map[int]:\n    a: 1\n",
        ),
        (
            "output: list[int]? {\n    a: 1,\n}\n",
            "output: list[int]?:\n    a: 1\n",
        ),
        // A value goes on after an operator.
        (
            "output: {\n    a: 1 +\n        2\n    b: 3\n}\n",
            "output:\n    a: 1 + 2\n    b: 3\n",
        ),
        // Braces without a field and a comment are one token in every layout.
        ("output: f({\n\n}, [{ }])\n", "output: f({}, [{}])\n"),
        // A typed block and a quoted key stay.
        (
            "output: list[Server] :\n  - \"Server\" : \"foo\"\n  - Server:\n      host:\"db\"\n",
            "output: list[Server]:\n    - \"Server\": \"foo\"\n    - Server:\n          host: \"db\"\n",
        ),
    ] {
        let once = format_ok(source);
        assert_eq!(once, want, "{source}");
        assert_eq!(format_ok(&once), once, "{source}");
    }
}

#[test]
fn comments_in_braces_keep_their_order_in_the_block() {
    for (source, want) in [
        (
            "values:\n    web: Server {    # The public server.\n\n        host: \"a\", # one\n\n        # two\n        port: 1 }    # three\n    db: 1\n",
            "values:\n    web: Server:    # The public server.\n        host: \"a\"    # one\n\n        # two\n        port: 1\n        # three\n    db: 1\n",
        ),
        (
            "values:\n    web: Server {\n        host: \"a\"\n        # last\n    }\n    # next\n    db: 1\n",
            "values:\n    web: Server:\n        host: \"a\"\n        # last\n    # next\n    db: 1\n",
        ),
        // A documentation comment is separated from the code after it, and
        // not from the end of the file.
        (
            "values:\n    web: Server {\n        host: \"a\"\n    }    ## three\n    db: 1\n",
            "values:\n    web: Server:\n        host: \"a\"\n        ## three\n\n    db: 1\n",
        ),
        (
            "output: Server {\n    host: \"a\"\n}    ## three\n",
            "output: Server:\n    host: \"a\"\n    ## three\n",
        ),
        (
            "output: Server {\n    host: \"a\"\n    ## last\n}\n",
            "output: Server:\n    host: \"a\"\n    ## last\n",
        ),
        // A comment in the type keeps the source text of the head.
        (
            "output: Page[  # why\n    int\n] {\n    a: 1,\n}\n",
            "output: Page[    # why\n    int\n]:\n    a: 1\n",
        ),
        (
            "output: list[  # why\n    int\n] =\n  - 1\n",
            "output: list[    # why\n    int\n] =\n    - 1\n",
        ),
        (
            "exec (a  # why\n):\n  on failure:\n    message \"x\"\n",
            "exec (a    # why\n):\n    on failure:\n        message \"x\"\n",
        ),
        (
            "output:\n    -   value: Page[  # why\n            int\n        ] {a: 1}\n        b: 2\n",
            "output:\n    - value: Page[    # why\n          int\n      ] {a: 1}\n      b: 2\n",
        ),
        // An expression that goes on after a comment needs the braces.
        (
            "output: Page {\n    a: 1 + # why\n        2\n    b: 1\n}\n",
            "output: Page {\n    a: 1 +    # why\n        2\n    b: 1\n}\n",
        ),
        (
            "output: Page {\n    child: Page {\n        a: 1 + # why\n            2\n    }\n    b: f( # so\n        1)\n}\n",
            "output: Page:\n    child: Page {\n        a: 1 +    # why\n            2\n    }\n    b: f(    # so\n        1,\n    )\n",
        ),
        // Every operator can end a line between braces, and the brackets
        // after it close in the column of their line.
        (
            "output: {\n  a: 1 +  # one\n   [\n    2,\n  ]\n  b: not  # two\n   c\n  d: x if  # three\n   y else  # four\n    z\n  e: -  # five\n   1\n  f: x is  # six\n   missing\n  g: x |>  # seven\n   trim\n  h: x ??\n   ## eight\n   # nine\n   {\n    i: 1\n   }\n}\n",
            "output: {\n    a: 1 +    # one\n        [\n            2,\n        ]\n    b: not    # two\n        c\n    d: x if    # three\n        y else    # four\n        z\n    e: -    # five\n        1\n    f: x is    # six\n        missing\n    g: x |>    # seven\n        trim\n    h: x ??\n        ## eight\n        # nine\n        {\n            i: 1\n        }\n}\n",
        ),
        // The selector of `@build` takes a last comma too.
        (
            "@build(\n  os): \"linux\"\nparam a: int\noutput: a\n",
            "@build(\n    os,\n): \"linux\"\nparam a: int\noutput: a\n",
        ),
        // A comment in the list of an element stays with it.
        (
            "output:\n    # first\n    - host: \"a\"    # one\n      # two\n      port: 1\n\n    # second\n    - Server {\n        host: \"b\",    # three\n        # four\n      }    # five\n",
            "output:\n    # first\n    - host: \"a\"    # one\n      # two\n      port: 1\n\n    # second\n    - Server {\n        host: \"b\"    # three\n        # four\n    }    # five\n",
        ),
    ] {
        let once = format_ok(source);
        assert_eq!(once, want, "{source}");
        assert_eq!(format_ok(&once), once, "{source}");
    }
}

#[test]
fn braces_on_a_line_that_is_too_long_open_from_the_outside_in() {
    let fill = |width: usize, line: &str| "x".repeat(width - (line.len() - "@".len()));
    for (line, open) in [
        // The typed literal becomes a block, and its fields fit.
        (
            "    web: Server {host: \"@\", disk: Disk {size: 1}}",
            "    web: Server:\n        host: \"@\"\n        disk: Disk {size: 1}",
        ),
        // Only the outermost record literals of the line open.
        (
            "    web: [{host: \"@\", disk: {size: 1}}, 1, {a: 1}]",
            "    web: [{\n        host: \"@\"\n        disk: {size: 1}\n    }, 1, {\n        a: 1\n    }]",
        ),
        (
            "    web: {none: {}, some: {host: \"@\"}}",
            "    web:\n        none: {}\n        some: {host: \"@\"}",
        ),
        // Brackets and parentheses keep their form.
        ("    web: [f(\"@\"), [1]]", "    web: [f(\"@\"), [1]]"),
        // The comment counts.
        (
            "    web: Server {host: \"@\"}    # why",
            "    web: Server:\n        host: \"@\"\n        # why",
        ),
    ] {
        for width in [100, 101] {
            let text = fill(width, line);
            let source = format!("values:\n{}\n", line.replace('@', &text));
            let want = if width == 100 {
                source.clone()
            } else {
                format!("values:\n{}\n", open.replace('@', &text))
            };
            let once = format_ok(&source);
            assert_eq!(once, want, "{width}: {line}");
            assert_eq!(format_ok(&once), once, "{width}: {line}");
        }
    }
    // The lines of the fields are measured again.
    let long = "x".repeat(90);
    let source = format!("output: Server {{disk: Disk {{name: \"{long}\"}}, port: 1}}\n");
    let want = format!("output: Server:\n    disk: Disk:\n        name: \"{long}\"\n    port: 1\n");
    assert_eq!(format_ok(&source), want);
    assert_eq!(format_ok(&want), want);
    // A line of properties becomes a block first.
    let name = "x".repeat(70);
    let source = format!("deploy \"x\", server: Server {{name: \"{name}\"}}, force: true\n");
    let want = format!("deploy \"x\":\n    server: Server {{name: \"{name}\"}}\n    force: true\n");
    assert_eq!(format_ok(&source), want);
}

#[test]
fn directives_of_elements_and_outputs_keep_their_place() {
    for (source, want) in [
        (
            "values:\n  items:\n    @nolint( rule1 ):'a'\n    - Server:\"foo\"\n    -\n      @nolint(rule1): 'b'\n      - 1\n@nolint(rule1,rule2): \"c\"\noutput:\n  @nolint(rule1): \"d\"\n  @nolint(rule2): \"e\"    # why\n  - 1\n",
            "values:\n    items:\n        @nolint(rule1): 'a'\n        - Server: \"foo\"\n        -\n            @nolint(rule1): 'b'\n            - 1\n@nolint(rule1, rule2): \"c\"\noutput:\n    @nolint(rule1): \"d\"\n    @nolint(rule2): \"e\"    # why\n    - 1\n",
        ),
        (
            "output: collect\n    # every host\n    each: x in xs\n    item:\n      # one\n      @nolint(rule1): \"a\"\n      - x\n",
            "output: collect\n    # every host\n    each: x in xs\n    item:\n        # one\n        @nolint(rule1): \"a\"\n        - x\n",
        ),
    ] {
        let once = format_ok(source);
        assert_eq!(once, want, "{source}");
        assert_eq!(format_ok(&once), once, "{source}");
    }
}

#[test]
fn the_settings_of_a_session_have_a_colon_only_before_a_block() {
    let long = "x".repeat(80);
    for (source, want) in [
        (
            "sessions:\n  a: ssh host:\"a\" ,port:22\n  b: ssh : # why\n    host:\"b\"\n",
            "sessions:\n    a: ssh host: \"a\", port: 22\n    b: ssh:    # why\n        host: \"b\"\n".to_owned(),
        ),
        (
            "sessions:\n    a: ssh host: \"a\", port: 22, user: \"u\", agent: true    # last\n",
            "sessions:\n    a: ssh:\n        host: \"a\"\n        port: 22\n        user: \"u\"\n        agent: true    # last\n".to_owned(),
        ),
        (
            &format!("sessions:\n    a: ssh host: \"{long}\", port: 22\n"),
            format!("sessions:\n    a: ssh:\n        host: \"{long}\"\n        port: 22\n"),
        ),
    ] {
        let once = format_ok(source);
        assert_eq!(once, want, "{source}");
        assert_eq!(format_ok(&once), once, "{source}");
    }
}
