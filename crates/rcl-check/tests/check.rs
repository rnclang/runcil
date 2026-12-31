//! Tests of the checker: the check cases of slice 1, the sources of the run
//! cases, and the plans that the checker writes.

use rcl_contract::{Contract, Profile};
use rcl_plan::{Constant, ExprKind, Plan, PresenceTest, Step, Type, VarKind};

fn contracts() -> Vec<Contract> {
    rcl_contract::spec()
}

fn check(source: &str, profile: &Profile) -> Result<Plan, Vec<rcl_diag::Diagnostic>> {
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    rcl_check::check(&parsed, &contracts(), profile)
}

fn check_all(source: &str) -> Result<Plan, Vec<rcl_diag::Diagnostic>> {
    check(source, &Profile::all(&contracts()))
}

// A validator test needs the operator or call whose operands it mutates.
fn unfolded(source: &str) -> Result<Plan, Vec<rcl_diag::Diagnostic>> {
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    let cs = contracts();
    rcl_check::check_with_folding(&parsed, &cs, &Profile::all(&cs), rcl_check::Folding::Off)
        .map(|checked| checked.plan)
}

/// The value of a constant without a record.
fn eval(expr: &rcl_plan::Expr) -> Result<Option<rcl_fold::Value>, rcl_diag::Diagnostic> {
    rcl_fold::eval(
        expr,
        &rcl_fold::Records::new(),
        &rcl_fold::Budget::default(),
    )
}

#[test]
fn record_declarations_resolve_later_types_and_keep_embedded_field_order() {
    let source = r#"type Node:
    id: int
    embed Address
    owner?: string?
    children: map[list[Address?]]

type Address:
    host: string
    port?: int

param Node: Node
output: Node.host
"#;
    let p = check_all(source).unwrap();
    round_trip("record declaration", &p);
    let node = p.record("Node").unwrap();
    assert_eq!(
        node.fields
            .iter()
            .map(|f| (f.name.as_str(), f.optional))
            .collect::<Vec<_>>(),
        [
            ("id", false),
            ("host", false),
            ("port", true),
            ("owner", true),
            ("children", false)
        ]
    );
    assert_eq!(node.fields[3].ty, Type::nullable(Type::String));
    assert_eq!(
        node.fields[4].ty,
        Type::map(Type::list(Type::nullable(Type::Record("Address".into()))))
    );
    let out = p.scenario.output.unwrap();
    assert!(matches!(out.kind, ExprKind::Field { index: 1, .. }));
}

#[test]
fn common_records_merge_presence_and_nested_types_in_left_order() {
    for output in [
        "left if choose else right",
        "[left, right][0]",
        "match choose\n    true: left\n    else: right",
        "optional ?? right",
        "default(left, right)",
        "concat([left], [right])[0]",
    ] {
        let source = format!(
            r#"type Left:
    name: string
    count?: int
    note: string? = null
type Right:
    note?: string?
    count: int?
    name: string?
param left: Left
param right: Right
param optional: Left?
param choose: bool
output: {output}
"#
        );
        let plan = check_all(&source).unwrap_or_else(|errors| panic!("{output}: {errors:?}"));
        round_trip(output, &plan);
        let ty = &plan.scenario.output.as_ref().unwrap().ty;
        let record = plan.record(ty.record().unwrap()).unwrap();
        let fields = record
            .fields
            .iter()
            .map(|f| (f.name.as_str(), f.ty.clone(), f.optional))
            .collect::<Vec<_>>();
        assert_eq!(
            fields,
            [
                ("name", Type::nullable(Type::String), false),
                ("count", Type::nullable(Type::Int), true),
                ("note", Type::nullable(Type::String), true),
            ],
            "{output}"
        );
        assert!(record.fields.iter().all(|f| f.default.is_none()));
    }
}

#[test]
fn common_records_prefer_a_compatible_input_and_report_the_first_conflict() {
    let source = "type One:\n    id: int\ntype Two:\n    tag?: bool\n    id: int?\nparam a: One\nparam b: Two\n";
    for output in ["[a, b]", "[b, a, b]"] {
        let plan = check_all(&format!("{source}output: {output}\n")).unwrap();
        round_trip(output, &plan);
        assert_eq!(
            plan.scenario.output.unwrap().ty,
            Type::list(Type::Record("Two".into()))
        );
    }
    let errors = check_all(&format!(
        "{source}param bad: map[int]\noutput: [a, b, bad]\n"
    ))
    .unwrap_err();
    assert_eq!(errors[0].code.to_string(), "RCL2301");
    assert_eq!(errors[0].position.column, 16);
    for fields in ["id: string", "id: int\n    tag: bool", "other: int"] {
        let source = format!(
            "type A:\n    id: int\ntype B:\n    {fields}\nparam a: A\nparam b: B\noutput: [a, b]\n"
        );
        let errors = check_all(&source).unwrap_err();
        assert_eq!(errors[0].code.to_string(), "RCL2301", "{fields}");
        assert_eq!(errors[0].position.column, 13);
    }
}

#[test]
fn common_records_share_repeated_child_layouts() {
    let mut source =
        String::from("type A0:\n    a?: int\n    b: int\ntype B0:\n    b?: int\n    a: int\n");
    for i in 1..=24 {
        for side in ['A', 'B'] {
            let child = format!("{side}{}", i - 1);
            source.push_str(&format!(
                "type {side}{i}:\n    x: {child}\n    y: {child}\n"
            ));
        }
    }
    source.push_str("param a: map[list[A24?]]\nparam b: map[list[B24]]\noutput: [a, b]\n");
    let plan = check_all(&source).unwrap();
    round_trip("common layout graph", &plan);
    assert_eq!(
        plan.types
            .iter()
            .filter(|r| r.name.starts_with("record.common."))
            .count(),
        25
    );
}

#[test]
fn structural_assignments_match_fields_by_name_at_every_depth() {
    let source = r#"type Data:
    name: string
    count: int
    note?: string?
type View:
    count: int?
    name: any
    extra?: bool
    note?: string?
type Source:
    rows: map[list[Data?]]
type Target:
    rows: map[list[View?]]
    info?: string
param s: Source
param row: Data
param view: View = row
param data: any = s
output: Target = s
"#;
    let mut plan = check_all(source).unwrap();
    round_trip("structural assignment", &plan);
    let output = plan.scenario.output.as_mut().unwrap();
    assert_eq!(output.ty, Type::Record("Target".into()));
    let ExprKind::Widen { value } = &output.kind else {
        panic!()
    };
    assert_eq!(value.ty, Type::Record("Source".into()));
    output.ty = Type::Record("View".into());
    assert!(
        plan.validate()
            .unwrap_err()
            .to_string()
            .contains("cannot widen")
    );
}

#[test]
fn structural_assignments_work_in_typed_places_and_calls() {
    for output in [
        "list[View] = [row]",
        "View? = row",
        "list[View?] = rows",
        "any = rows",
        "list[any] = rows",
        "reverse[View](rows)",
        "rows |> reverse[View]()",
        "row in views",
        "Box =\n    value: row",
    ] {
        let source = format!(
            r#"type Data:
    id: int
type View:
    tag?: string
    id: int?
type Box:
    value: View
param row: Data
param rows: list[Data]
param views: list[View]
output: {output}
"#
        );
        let plan = check_all(&source).unwrap_or_else(|errors| panic!("{output}: {errors:?}"));
        round_trip(output, &plan);
    }
}

#[test]
fn structural_assignments_never_add_required_fields_or_drop_source_fields() {
    for (fields, from, to, code) in [
        ("id: int\n    extra?: bool", "View", "Data", "RCL2301"),
        ("id: int\n    port: int = 80", "Data", "View", "RCL2301"),
        ("id: string", "Data?", "View", "RCL2301"),
        ("id: int", "partial[Data]", "View", "RCL2301"),
        ("id: int", "Data?", "View", "RCL2304"),
        ("id: int", "Data", "map[any]", "RCL2301"),
        ("id: int", "list[Data?]", "list[View]", "RCL2301"),
        ("id: int", "any", "View", "RCL2301"),
    ] {
        let source = format!(
            "type Data:\n    id: int\ntype View:\n    {fields}\nparam input: {from}\noutput: {to} = input\n"
        );
        let errors = check_all(&source).unwrap_err();
        assert_eq!(errors[0].code.to_string(), code, "{source} {errors:?}");
    }
}

#[test]
fn partial_records_only_clear_top_level_requirements_and_defaults() {
    let source = r#"type Node:
    id: int
    address: Address
    enabled: bool = true
    label?: string?
type Address:
    city: string
    port: int = 80
type Patch:
    embed partial[Node]
    stamp: int
type Change:
    before: Node
    after: partial[Node]

param nodes: list[partial[Node]]
param config: partial[Node]
param patch: Patch

values:
    first: partial[Node]:
        label: null
        id: 8

output:
    nodes: nodes
    config: config
    patch: patch
    first: first
    decoded: json.decode[partial[Node]]("{}")
"#;
    let p = check_all(source).unwrap();
    round_trip("partial record", &p);
    let node = p.record("Node").unwrap();
    let Type::Record(key) = &p.record("Change").unwrap().fields[1].ty else {
        panic!()
    };
    assert_eq!(key, "partial[Node]");
    let partial = p.record(key).unwrap();
    assert_eq!(partial.fields.len(), node.fields.len());
    for (field, original) in partial.fields.iter().zip(&node.fields) {
        assert_eq!(field.name, original.name);
        assert_eq!(field.ty, original.ty);
        assert!(field.optional && field.default.is_none());
    }
    assert!(node.fields[2].default.is_some());
    let city = &p.record("Address").unwrap().fields[0];
    assert!(!city.optional);
    let patch = p.record("Patch").unwrap();
    assert_eq!(&patch.fields[..4], partial.fields.as_slice());
    assert!(!patch.fields[4].optional);
    let nested =
        check_all(&source.replace("config: partial[Node]", "config: partial[partial[Node]]"))
            .unwrap();
    // The inferred output layout includes its byte offset in its identity.
    assert_eq!(nested.types.len(), p.types.len());
    assert_eq!(nested.record(key), Some(partial));
    assert_eq!(
        nested.var(nested.scenario.params[1].var).ty,
        Type::Record(key.clone())
    );
    round_trip("partial of a partial", &nested);
}

#[test]
fn partial_records_are_visible_in_template_signatures_and_dependencies() {
    let source = r#"type Config:
    labels: map[string]
    port: int = 80

template label:
    param c: partial[Config]
    text: "$(c.port ?? 443)"

values:
    config: partial[Config]:
        labels:
            "$key": "db"
    key: "env"

output: render(label, c: config)
"#;
    let p = check_all(source).unwrap();
    round_trip("a template input of a partial type", &p);
    let [Step::Values(values)] = p.scenario.steps.as_slice() else {
        panic!()
    };
    assert_eq!(p.var(values.entries[0].var).name, "key");
}

#[test]
fn partial_records_check_the_type_argument_and_preserve_field_types() {
    for (line, code, column) in [
        ("type T:\n    child: partial[T]", "RCL2008", 6),
        ("param a: partial", "RCL2305", 10),
        ("param a: partial[int]", "RCL2305", 18),
        ("param a: partial[list[S]]", "RCL2305", 18),
        ("param a: partial[S?]", "RCL2305", 18),
        ("param a: partial[S, int]", "RCL2305", 21),
        ("param a: partial[Unknown]", "RCL2005", 18),
        ("params:\n    embed partial[S]", "RCL2301", 11),
        ("output: partial[S] =\n    id: null", "RCL2304", 9),
    ] {
        let source = format!("type S:\n    id: int = 7\n{line}\n");
        let d = &check_all(&source).unwrap_err()[0];
        let at = if line.starts_with("params:") || line.starts_with("output:") {
            4
        } else {
            3
        };
        assert_eq!(d.code.to_string(), code, "{source} {d:?}");
        assert_eq!(
            (d.position.line, d.position.column),
            (at, column),
            "{source} {d:?}"
        );
    }
}

#[test]
fn generic_records_share_concrete_layouts_and_preserve_field_order() {
    let source = r#"type Pair[A, B]:
    left: A
    right: B
type Page[T]:
    items: list[T]
    next?: string?
type Server:
    host: string
    port: int = 80
type Labeled[T]:
    embed T
    label: string = "primary"

param page: Page[Labeled[Server]]
param resultPair: Pair[Page[int], Pair[bool, string?]]

values:
    copy: Pair[Page[int], Pair[bool, string?]]:
        left:
            items: [7]
        right:
            left: true
            right: null
    patch: partial[Labeled[Server]]:
        host: "db"

output:
    servers: page
    provided: resultPair
    copy: copy
    patch: patch
    first: page.items[0].host
"#;
    let plan = check_all(source).unwrap();
    round_trip("nested generic records", &plan);
    let p = &plan.scenario;
    let [Step::Values(values)] = p.steps.as_slice() else {
        panic!()
    };
    let pair = &plan.var(p.params[1].var).ty;
    assert_eq!(pair, &plan.var(values.entries[0].var).ty);
    assert_eq!(pair.source_name(), "Pair[Page[int], Pair[bool, string?]]");
    let pair = plan.record(pair.record().unwrap()).unwrap();
    assert_eq!(pair.fields[0].name, "left");
    let page = plan.record(pair.fields[0].ty.record().unwrap()).unwrap();
    assert_eq!(page.fields[0].ty, Type::list(Type::Int));
    assert!(page.fields[1].optional);
    let pair = plan.record(pair.fields[1].ty.record().unwrap()).unwrap();
    assert_eq!(pair.fields[0].ty, Type::Bool);
    assert_eq!(pair.fields[1].ty, Type::nullable(Type::String));
}

#[test]
fn generic_records_resolve_substituted_keys_and_template_arguments() {
    let source = r#"type Data[T]:
    values: T
type Config[T]:
    data: Data[map[T]]
    limit: T?

template show:
    param cfg: Config[int?]
    text: "$(cfg.data.values['team'] ?? 0)"

values:
    cfg: Config[int?]:
        limit: null
        data:
            values:
                "$key": 9
    key: "team"

output: render(show, cfg: cfg)
"#;
    let p = check_all(source).unwrap();
    round_trip("map keys in an instance", &p);
    let [Step::Values(values)] = p.scenario.steps.as_slice() else {
        panic!()
    };
    assert_eq!(p.var(values.entries[0].var).name, "key");
}

#[test]
fn parameter_docs_follow_indentation_and_keep_the_authors_text() {
    let source = "## File.\n\n## Group.\nparams:\n    first: string\n    ### Port\n    ##\n    ##  Set this.  \n    primary port: int\n    ## Trailing only.\n    # No help here.\n    other: int\n    ## Wrong indentation.\nparam last: int\n";
    for input in [source.to_owned(), source.replace('\n', "\r\n")] {
        let plan = check_all(&input).unwrap();
        let docs: Vec<_> = plan
            .command_line
            .iter()
            .map(|opt| opt.doc.as_deref())
            .collect();
        assert_eq!(docs, [None, Some("# Port\n\n Set this."), None, None]);
    }
    for prefix in ["##   \n", "## Away.\n\n", "param a: int ## After code\n"] {
        let plan = check_all(&format!("{prefix}param b: int\n")).unwrap();
        assert!(
            plan.command_line.last().unwrap().doc.is_none(),
            "{prefix:?}"
        );
    }
}

#[test]
fn generic_records_retain_documentation_and_defaults_in_parameter_embeds() {
    let source = r#"type Base:
    ## Server name.
    host: string
type Options[T, N]:
    embed T
    ## Public port.
    port: N = 443

params:
    embed Options[Base, int]

output: host
"#;
    let plan = check_all(source).unwrap();
    round_trip("parameters from a generic embed", &plan);
    assert_eq!(plan.command_line[0].doc.as_deref(), Some("Server name."));
    assert_eq!(plan.command_line[1].doc.as_deref(), Some("Public port."));
    assert_eq!(plan.command_line[1].default_text.as_deref(), Some("443"));
    let hidden = source.replace("output: host", "template label:\n    text: host");
    let d = &check_all(&hidden).unwrap_err()[0];
    assert_eq!(d.code, rcl_diag::Code::NotVisible, "{d:?}");
}

#[test]
fn generic_records_report_a_shared_failed_instance_once() {
    let mut source = String::from("type Bad[T]:\n    value: T = 1\n");
    let mut previous = "Bad".to_string();
    for i in 0..24 {
        source.push_str(&format!(
            "type L{i}[T]:\n    left: {previous}[T]\n    right: {previous}[T]\n"
        ));
        previous = format!("L{i}");
    }
    source.push_str(&format!(
        "type Parent[T]:\n    embed {previous}[T]\nparam bad: Parent[bool]\nparam also: Bad[bool]\n"
    ));
    let d = check_all(&source).unwrap_err();
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].code.to_string(), "RCL2301");
    assert_eq!((d[0].position.line, d[0].position.column), (2, 16));
}

#[test]
fn generic_records_keep_origins_for_a_template_layout_used_by_partial() {
    let source = r#"type Box[T]:
    value: T
template first:
    values:
        b: Box[int]:
            value: 1
    text: "$(b.value)"
values:
    patch: partial[Box[int]]:
        value: 2
output: patch.value ?? 0
"#;
    let plan = check_all(source).unwrap();
    round_trip("partial after template", &plan);
    assert!(plan.record("partial[Box(int)]").unwrap().fields[0].optional);
}

#[test]
fn generic_records_report_all_errors_after_a_dependency_probe() {
    let source =
        "type Bad[T]:\n    a: T = 1\n    b: T = 2\nvalues:\n    x: Bad[bool]:\n        a: true\n";
    let errors = check_all(source).unwrap_err();
    let lines: Vec<_> = errors
        .iter()
        .filter(|d| d.code == rcl_diag::Code::TypeMismatch)
        .map(|d| d.position.line)
        .collect();
    assert_eq!(lines, [2, 3]);
}

#[test]
fn generic_records_bound_repeated_expansion() {
    let mut source = String::from("type Pair[A, B]:\n    a: A\n    b: B\n");
    for i in 0..18 {
        source.push_str(&format!(
            "type L{i}[T]:\n    child: L{}[Pair[T, T]]\n",
            i + 1
        ));
    }
    source.push_str("type L18[T]:\n    item: T\nparam root: L0[int]\n");
    let d = &check_all(&source).unwrap_err()[0];
    assert_eq!(d.code.to_string(), "RCL4012", "{d:?}");
}

/// Runs a check of deeply nested source. The frames of a build without
/// optimization are large, and the stack of a test is small.
fn deep(check: impl FnOnce() + Send + 'static) {
    let thread = std::thread::Builder::new().stack_size(64 << 20);
    thread.spawn(check).unwrap().join().unwrap();
}

/// A type that uses the one before it twice doubles the number of record types
/// with every declaration.
#[test]
fn generic_records_bound_the_number_of_instances() {
    let source = |levels: usize| {
        let mut source = String::from("type G0[A]:\n    a: A\n    b: A\n\n");
        for i in 1..levels {
            let last = i - 1;
            source.push_str(&format!(
                "type G{i}[A]:\n    a: G{last}[list[A]]\n    b: G{last}[map[A]]\n\n"
            ));
        }
        source + &format!("param p: G{}[int]\n", levels - 1)
    };
    // values.md, section 18 : at least 1,000.
    check_all(&source(10)).unwrap();
    for levels in [23, 60] {
        let errors = check_all(&source(levels)).unwrap_err();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].code.to_string(), "RCL4012");
        // The reference of the parameter, and no place inside a type.
        let line = source(levels).lines().count() as u32;
        let at = &errors[0].position;
        assert_eq!((at.line, at.column), (line, 10));
    }
}

/// A check computes the constants of a source, which can be of anybody, and
/// stops before they take the memory of the machine.
#[test]
fn constants_have_a_limit_of_size() {
    deep(|| {
        // A text of 10 to the power of `levels + 1` bytes.
        let text = |levels: usize| {
            let open = "replace(".repeat(levels);
            let close = ", \"a\", \"aaaaaaaaaa\")".repeat(levels);
            format!("{open}\"aaaaaaaaaa\"{close}")
        };
        let mega = text(5);
        let accepted = [
            format!("len({mega})"),
            // Few matches of a long text, with a long replacement.
            format!("len(regex.replace({mega}, 'b', \"{}\"))", "x".repeat(1000)),
            format!("len(regex.split({mega}, 'b'))"),
            "len(yaml.decode[list[string]](\"- &a x\\n- *a\\n\"))".to_owned(),
            format!("len(regex.findAll({mega}, 'a+'))"),
            format!("len(\"{}\" + \"y\")", "x".repeat(1 << 20)),
        ];
        for value in accepted {
            check_all(&format!("output: {value}\n")).unwrap_or_else(|e| panic!("{value}: {e:?}"));
        }
        let kilo = text(2);
        let refused = [
            format!("len({})", text(30)),
            format!("len(join(split({mega}, \"a\"), {kilo}))"),
            format!("len(regex.replace({}, 'a', {kilo}))", text(4)),
            format!("len(regex.findAll({}, 'a{}'))", text(4), "()".repeat(20)),
            format!("len(\"{}\")", format!("$({mega})").repeat(100)),
            format!("len({}\"\")", format!("{mega} + ").repeat(100)),
            format!("len(json([[[[split({mega}, \"a\")]]]], indent: 16))"),
            format!(
                "len(yaml.decode[list[string]](\"- &a {}\\n{}\"))",
                "x".repeat(10_000),
                "- *a\\n".repeat(10_000)
            ),
            format!("len(min({}\"\"))", format!("{mega}, ").repeat(100)),
        ];
        for value in refused {
            let errors = check_all(&format!("output: {value}\n")).unwrap_err();
            assert_eq!(errors.len(), 1, "{value}: {errors:?}");
            assert_eq!(errors[0].code.to_string(), "RCL4012", "{value}");
        }
        // The error stands at the function that makes the value too large. The
        // seventh one makes 100 MB, and 23 stand around it.
        let errors = check_all(&format!("output: len({})\n", text(30))).unwrap_err();
        assert_eq!(errors[0].position.column, 13 + 23 * 8);
        // The limit holds for all constants of a source together.
        let line = format!("message \"$(len({mega}))\"\n");
        check_all(&line.repeat(10)).unwrap();
        let errors = check_all(&line.repeat(100)).unwrap_err();
        assert_eq!(errors[0].code.to_string(), "RCL4012");
        // A program computes a large value itself.
        let plan = check_all(&format!("output: {mega}\n")).unwrap();
        assert!(plan.to_json().len() < 10_000);
    });
}

/// The time of the check must not double with every level.
#[test]
fn membership_in_nested_literals_is_checked_once_for_each_level() {
    deep(|| {
        for (branch, code) in [
            ("1", None),
            ("null", Some("RCL2304")),
            ("nosuch", Some("RCL2001")),
        ] {
            let open = format!("1 in [{branch} if ").repeat(60);
            let source = format!("output: {open}1 in [1]{}\n", " else 2]".repeat(60));
            let errors = check_all(&source).err().unwrap_or_default();
            assert_eq!(errors.first().map(|e| e.code.to_string()).as_deref(), code);
        }
    });
}

/// An outer `in` checks its list twice, and an inner one keeps its result. The
/// name of a comprehension is one variable for both checks.
#[test]
fn membership_over_the_name_of_a_comprehension_in_another_membership() {
    for (name, source) in [
        (
            "a literal on the left",
            "output: 1 in [len([p for p in ports when p in [80, 8080]])]\n",
        ),
        (
            "a name on the left",
            "output: count in [len([p for p in ports when p in [80, 8080]])]\n",
        ),
        (
            "a comprehension on the left",
            "output: [p for p in ports when p in [80]] in [[80]]\n",
        ),
        (
            "a comprehension in a comprehension",
            "output: 1 in [len([p for p in ports when 1 in [len([q for q in ports when q in [p]])]])]\n",
        ),
    ] {
        let source = format!("param ports: list[int] = [80, 443]\nparam count: int = 1\n{source}");
        round_trip(name, &check_all(&source).unwrap());
    }
    deep(|| {
        let mut value = "1".to_owned();
        for i in 0..40 {
            value = format!("len([p{i} for p{i} in ports when p{i} in [{value}]])");
        }
        let source = format!("param ports: list[int] = [80, 443]\noutput: 1 in [{value}]\n");
        check_all(&source).unwrap().validate().unwrap();
    });
}

#[test]
fn generic_records_check_declarations_arity_and_cycles() {
    check_all("type Box[T]:\n    value: T\n").unwrap();
    for (source, code, at) in [
        ("type Box[T]:\n    x: Unknown\n", "RCL2005", (2, 8)),
        ("type Box[T]:\n    x: T = unknown\n", "RCL2001", (2, 12)),
        (
            "type Box[T]:\n    x: partial[list[T]]\n",
            "RCL2305",
            (2, 16),
        ),
        ("type Box[T]:\n    embed map[T]\n", "RCL2301", (2, 11)),
        ("type Box[T]:\n    x: T[int]\n", "RCL2305", (2, 10)),
        ("type Box[T]:\n    x: T\n    x: T\n", "RCL2006", (3, 5)),
        ("type Box[T, T]:\n    x: T\n", "RCL2006", (1, 13)),
        ("type Box[string]:\n    x: string\n", "RCL2007", (1, 10)),
        ("type Box[Box]:\n    x: Box\n", "RCL2007", (1, 10)),
        ("type Box[T]:\n    x: list[Box[int]]\n", "RCL2008", (1, 6)),
        ("type Box[T]:\n    x: T\nparam b: Box\n", "RCL2305", (3, 10)),
        (
            "type Pair[A, B]:\n    x: A\nparam b: Pair[int]\n",
            "RCL2305",
            (3, 10),
        ),
        (
            "type Box[T]:\n    x: T\nparam b: Box[int, string]\n",
            "RCL2305",
            (3, 19),
        ),
        (
            "type Box[T]:\n    embed T\nparam b: Box[int]\n",
            "RCL2301",
            (2, 11),
        ),
        (
            "type Box[T]:\n    x: T = 1\nparam b: Box[bool]\n",
            "RCL2301",
            (2, 12),
        ),
    ] {
        let d = &check_all(source).unwrap_err()[0];
        assert_eq!(d.code.to_string(), code, "{source} {d:?}");
        assert_eq!((d.position.line, d.position.column), at, "{source} {d:?}");
    }
}

#[test]
fn record_declarations_check_names_and_cycles_before_use() {
    for (source, code, at) in [
        ("type Args:\n    id: int\n", "RCL2006", (1, 6)),
        ("type S:\n    a: int\n    a?: int\n", "RCL2006", (3, 5)),
        (
            "type S:\n    a: int\n\ntype S:\n    b: int\n",
            "RCL2006",
            (4, 6),
        ),
        (
            "type S:\n    a: int\n\ntype T:\n    a: int\n    embed S\n",
            "RCL2006",
            (6, 11),
        ),
        ("type S:\n    a: map[list[S?]]\n", "RCL2008", (1, 6)),
        (
            "type S:\n    embed T\n\ntype T:\n    a: S\n",
            "RCL2008",
            (1, 6),
        ),
        ("type S:\n    a: Missing[int]\n", "RCL2005", (2, 8)),
        ("type S:\n    embed list[int]\n", "RCL2301", (2, 11)),
        (
            "type S:\n    a: int\n\ntype T:\n    embed S?\n",
            "RCL2301",
            (5, 11),
        ),
        (
            "type S:\n    a: int\n\nparam a: S[int]\n",
            "RCL2305",
            (4, 12),
        ),
    ] {
        let errors = check_all(source).unwrap_err();
        let d = &errors[0];
        assert_eq!(d.code.to_string(), code, "{source} {d:?}");
        assert_eq!((d.position.line, d.position.column), at, "{source} {d:?}");
    }
}

#[test]
fn record_declarations_do_not_collide_with_parameter_records() {
    for name in ["args", "params"] {
        let p = check_all(&format!("type {name}:\n    label: string\n\nparam entry: {name}\noutput:\n    all: {name}\n    label: entry.label\n")).unwrap();
        round_trip(name, &p);
        assert_eq!(p.record(name).unwrap().fields[0].name, "label");
    }
}

#[test]
fn record_declarations_are_visible_in_isolated_templates() {
    let source = r#"type Package:
    name: string

template label:
    param pkg: Package
    text: "$(pkg.name)"

param v: Package
output: render(label, pkg: v)
"#;
    let p = check_all(source).unwrap();
    round_trip("a template input of a declared type", &p);
}

#[test]
fn record_field_defaults_fold_once_and_survive_embedding_and_serialization() {
    use rcl_plan::Constant;
    let source = r#"type Base:
    limit: int = 2 * 3
    label: string? = null
    ready?: bool
    count: int = default(7, parse[int]("bad"))
    ports: list[int] = [80, 443]

type Service:
    embed Base

param server: Service
output: server
"#;
    let mut p = check_all(source).unwrap();
    round_trip("record field defaults", &p);
    let base = p.record("Base").unwrap();
    assert_eq!(base.fields, p.record("Service").unwrap().fields);
    let defaults: Vec<_> = base.fields.iter().map(|f| f.default.clone()).collect();
    assert_eq!(
        defaults,
        [
            Some(Constant::Int(6)),
            Some(Constant::Null),
            None,
            Some(Constant::Int(7)),
            Some(Constant::List(vec![Constant::Int(80), Constant::Int(443)])),
        ]
    );
    let i = p.types.iter().position(|t| t.name == "Base").unwrap();
    p.types[i].fields[0].optional = true;
    assert!(p.validate().is_err());
    p.types[i].fields[0].optional = false;
    p.types[i].fields[4].default = Some(Constant::List(vec![Constant::Bool(true)]));
    assert!(p.validate().is_err());
}

/// A constant expression can hold records (language.md, section 8.10).
#[test]
fn records_and_bytes_are_constant() {
    use rcl_plan::Constant;
    let source = r#"type R:
    a: int
    b?: string

type Q:
    r: R = R {a: 1 + 1}
    rs: list[R?] = [{a: 1}, null, {b: "x", a: 2}]
    n: int = {deep: {port: 80}}.deep.port
    data: bytes = hex.decode("00ff")
    dynamic: any = {a: 1, data: hex.decode("ff")}

param q: Q = Q {}
param p: partial[Q]

output: q.r.a
"#;
    let int = Constant::Int;
    let record = |fields: &[(&str, Constant)]| {
        let fields = fields.iter().map(|(k, v)| ((*k).to_owned(), v.clone()));
        Constant::Record(fields.collect())
    };
    let expected = [
        record(&[("a", int(2))]),
        Constant::List(vec![
            record(&[("a", int(1))]),
            Constant::Null,
            record(&[("a", int(2)), ("b", Constant::String("x".into()))]),
        ]),
        int(80),
        Constant::Bytes(vec![0, 255]),
        Constant::Map(
            [
                ("a".to_owned(), int(1)),
                ("data".to_owned(), Constant::Bytes(vec![255])),
            ]
            .into(),
        ),
    ];
    for plan in [check_all(source).unwrap(), unfolded(source).unwrap()] {
        round_trip("records in defaults", &plan);
        let fields = &plan.record("Q").unwrap().fields;
        let defaults: Vec<_> = fields.iter().map(|f| f.default.clone().unwrap()).collect();
        assert_eq!(defaults, expected);
    }
    // A default of the wrong shape is no plan.
    let mut plan = check_all(source).unwrap();
    let i = plan.types.iter().position(|t| t.name == "Q").unwrap();
    for default in [record(&[]), record(&[("a", int(1)), ("c", int(1))])] {
        plan.types[i].fields[0].default = Some(default);
        assert!(plan.validate().is_err());
    }

    // A part that the evaluation does not reach has no error, as in the same
    // expression with a list.
    for (value, error) in [
        ("1 if {a: 1} == {a: 1} else 1 / 0", None),
        (r#"json({a: 1}) if true else "$(1 / 0)""#, None),
        ("{a: 1, b: 2}.b == 2 or 1 / 0 == 1", None),
        ("json({a: 1}) == '{}' or 1 / 0 == 1", Some("RCL4002")),
        ("[1, {a: 1}.a - 1][1] / {a: 0}.a", Some("RCL4002")),
    ] {
        let source = format!("values:\n    v: {value}\n");
        for result in [check_all(&source), unfolded(&source)] {
            let errors = result.err().unwrap_or_default();
            let codes: Vec<_> = errors.iter().map(|d| d.code.to_string()).collect();
            assert_eq!(codes, Vec::from_iter(error), "{source}");
        }
    }
}

/// An error in a declaration explains every use of its name (values.md,
/// section 17).
#[test]
fn an_error_in_a_declaration_gives_no_second_diagnostic() {
    let default = "type D:\n    a: string = nosuch\n    b: int = 1\n\n";
    // Each row: the source, and the only error.
    for (source, code, at) in [
        (
            "template t:\n    param nodes: list[Node]\n    values:\n        names: collect\n            each: node in nodes\n            item: node.name\n    text: json(names)\n".to_owned(),
            "RCL2005",
            (2, 23),
        ),
        (
            format!("{default}param d: D\nparam p: partial[D]\n\nmessage \"$(d.b) $(p.b)\"\nmessage json(D {{b: 2}})\n"),
            "RCL2001",
            (2, 17),
        ),
        (
            format!("{default}type E:\n    embed D\n    d: list[D]\n\nparam e: E\n\ntemplate t:\n    param d: D\n    text: \"$(d.b)\"\n\nmessage \"$(e.b)\"\nmessage render(t, d: {{b: 1}})\n"),
            "RCL2001",
            (2, 17),
        ),
        (
            "type A:\n    b: B?\n\ntype B:\n    a: A?\n    n: int\n\ntype C:\n    a: A\n\nparam b: B\nparam c: C\n\nmessage \"$(b.n) $(c.a.b.n)\"\n".to_owned(),
            "RCL2008",
            (1, 6),
        ),
    ] {
        let errors = check_all(&source).unwrap_err();
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        assert_eq!(errors[0].code.to_string(), code);
        assert_eq!((errors[0].position.line, errors[0].position.column), at);
    }
}

/// An argument of `render` and an entry of `input` have the type of the
/// parameter, like an argument of a module.
#[test]
fn the_parameter_of_a_template_gives_an_argument_its_type() {
    let head = "type Server:\n    host: string\n    port: int = 80\n\ntemplate t:\n    param ratio: float = 1.5\n    param ratios: list[float] = []\n    param server: Server = Server {host: \"x\"}\n    text: \"$ratio $(json(ratios)) $(json(server))\"\n\n";
    for (short, full) in [
        ("ratio: 2", "ratio: 2.0"),
        ("2", "2.0"),
        ("ratios: [1, 2]", "ratios: [1.0, 2.0]"),
        ("server: {host: \"a\"}", "server: Server {host: \"a\"}"),
    ] {
        let [short, full] = [short, full].map(|args| {
            let source = format!("{head}output: render(t, {args})\n");
            let plan = check_all(&source).unwrap_or_else(|d| panic!("{args}: {d:?}"));
            round_trip(args, &plan);
            without_positions(&plan)
        });
        assert_eq!(short, full);
    }
    let test = format!(
        "{head}test \"input\":\n    template: t\n    input:\n        ratio: 2\n        server:\n            host: \"b\"\n    expect: \"\"\n"
    );
    check_all(&test).unwrap();
    // The error is still that of the argument, after those of the call.
    for (args, code) in [
        ("ratio: \"a\"", "RCL2301"),
        ("server: {}", "RCL2203"),
        ("ratio: \"a\", other: 1", "RCL2202"),
    ] {
        let errors = check_all(&format!("{head}output: render(t, {args})\n")).unwrap_err();
        assert_eq!(errors.len(), 1, "{args}: {errors:?}");
        assert_eq!(errors[0].code.to_string(), code, "{args}");
    }
}

#[test]
fn record_field_defaults_diagnose_even_unused_types() {
    for (expr, code, column) in [
        ("1 + n", "RCL2208", 18),
        ("1 + nn", "RCL2001", 18),
        ("true", "RCL2301", 14),
        ("1 / 0", "RCL4002", 16),
        ("null", "RCL2304", 14),
    ] {
        let source = format!("type T:\n    x: int = {expr}\n\nparam n: int\n");
        let errors = check_all(&source).unwrap_err();
        let d = &errors[0];
        assert_eq!(d.code.to_string(), code, "{source} {d:?}");
        assert_eq!(
            (d.position.line, d.position.column),
            (2, column),
            "{source} {d:?}"
        );
    }
}

#[test]
fn typed_record_places_values_before_defaults_and_rejects_missing_required_slots() {
    let source = r#"type Base:
    label?: string?
    port: int = 400 + 43

type Server:
    embed Base
    id: int
    notes?: string

output: Server =
    id: 8
"#;
    let plan = check_all(source).unwrap();
    round_trip("sparse record", &plan);
    for indices in [vec![2], vec![2, 2], vec![2, 4], vec![], vec![0, 1]] {
        let mut bad = plan.clone();
        let ExprKind::Record {
            fields,
            field_indices,
            ..
        } = &mut bad.scenario.output.as_mut().unwrap().kind
        else {
            panic!("record")
        };
        assert_eq!(field_indices, &[2, 1]);
        assert!(matches!(fields[0].kind, ExprKind::Int { value: 8 }));
        assert!(matches!(fields[1].kind, ExprKind::Int { value: 443 }));
        *field_indices = indices.clone();
        assert!(bad.validate().is_err(), "{indices:?}");
    }
    let mut bad = plan;
    let ExprKind::Record {
        fields,
        field_indices,
        ..
    } = &mut bad.scenario.output.as_mut().unwrap().kind
    else {
        panic!("record")
    };
    fields.pop();
    field_indices.pop();
    assert!(
        bad.validate()
            .unwrap_err()
            .to_string()
            .contains("required record field port")
    );
}

#[test]
fn typed_record_map_keys_read_later_bindings_even_through_declarations() {
    let source = r#"type T:
    m: map[int]
values:
    t: T:
        m:
            "$key": 1
    key: "k"
output: t
"#;
    let p = check_all(source).unwrap();
    assert!(p.scenario.output.is_some());
    let [Step::Values(values)] = p.scenario.steps.as_slice() else {
        panic!("values")
    };
    assert_eq!(values.entries.len(), 2);
    assert_eq!(p.var(values.entries[0].var).name, "key");
    round_trip("record map key", &p);
    let source = source.replace("\"$key\": 1", "\"$t\": 1");
    assert_eq!(
        check_all(&source).unwrap_err()[0].code.to_string(),
        "RCL2008"
    );
}

#[test]
fn typed_record_collect_uses_the_non_null_item_type_and_nested_keys() {
    let source = r#"type Node:
    id: int
    weights: map[int]

type Cluster:
    nodes: list[Node?]
    active: Node

values:
    config: Cluster:
        nodes: collect
            each: i in [1, 2]
            item:
                id: i
                weights:
                    key: i
        active:
            id: 8
            weights:
                key: 3
    key: "port"
output: config
"#;
    let p = check_all(source).unwrap();
    assert!(p.scenario.output.is_some());
    round_trip("nullable record item", &p);
    let source = source.replace("key: 3", "\"static\": 3");
    let p = check_all(&source).unwrap();
    assert!(p.scenario.output.is_some());
    round_trip("collect with local map and later key", &p);
}

#[test]
fn typed_record_checks_keys_first_and_uses_expected_types_in_nested_lists() {
    let source = r#"type Node:
    id: int
    ratio: float = 1
    ready: bool = true
    start: datetime = parse[datetime]("2024-01-02T03:04:05Z")
    labels: list[string?] = ["web", null]
    tag: string? = null
    data: any = [1, null, false, 1s]
    note?: string

type Cluster:
    nodes: list[Node]

output: Cluster =
    nodes:
        - id: 1
        - ratio: 2
          id: 2
"#;
    round_trip("nested construction", &check_all(source).unwrap());
    for (fields, code, line, col) in [
        ("other: nn", "RCL2002", 6, 9),
        ("id: nn\n        id: 2", "RCL2204", 7, 9),
        ("label: 1", "RCL2203", 5, 8),
        ("id: false", "RCL2301", 6, 13),
    ] {
        let source = format!(
            "type Node:\n    id: int\n    label?: int\nvalues:\n    n: Node:\n        {fields}\n"
        );
        let errors = check_all(&source).unwrap_err();
        let d = &errors[0];
        assert_eq!(d.code.to_string(), code, "{source} {d:?}");
        assert_eq!(
            (d.position.line, d.position.column),
            (line, col),
            "{source} {d:?}"
        );
    }
}

#[test]
fn dynamic_data_accepts_heterogeneous_collections_and_static_field_names() {
    let source = r#"type Data:
    mixed: any = [1, null, false, 1.5, "ok", 1s]
    metadata: map[any]

param data: Data
param raw: any
param nested: list[any] = [raw, [true, data.mixed], null, []]
param labels: map[any]
output: any =
    raw: raw
    nested: nested
    z:
        "n": null
        flag: true
    labels: labels
"#;
    let p = check_all(source).unwrap();
    round_trip("dynamic data", &p);
    assert_eq!(p.record("Data").unwrap().fields[0].ty, Type::Any);
    assert_eq!(p.scenario.output.as_ref().unwrap().ty, Type::Any);
    assert!(Type::list(Type::nullable(Type::String)).widens_to(&Type::Any));
    assert!(!Type::Any.widens_to(&Type::Int));
    assert!(!Type::list(Type::Record("Data".into())).widens_to(&Type::Any));
}

#[test]
fn dynamic_data_preserves_type_errors_and_static_key_rules() {
    for (line, code) in [
        ("output: any[int] = v", "RCL2305"),
        ("output: bool = v", "RCL2301"),
        ("output: any =\n    (key): 1", "RCL1101"),
        ("output: any =\n    a: 1\n    a: 2", "RCL2204"),
        ("output: parse[any](key)", "RCL2305"),
    ] {
        let errors = check_all(&format!("param v: any\nparam key: string\n{line}\n")).unwrap_err();
        assert_eq!(errors[0].code.to_string(), code, "{line} {errors:?}");
    }
}

#[test]
fn scalar_types_bind_parse_compare_and_format() {
    let source = r#"type Data:
    dates: list[datetime?]
    ratio: float = parse[float]("0.5")
    epoch: datetime = parse[datetime]("2000-02-29T00:00:00Z")

param at: datetime
param data: Data
param limits: map[float]
exec "test" as step
output:
    old: at <= data.epoch
    past: data.dates
    high: data.ratio >= parse[float]("0.75")
    elapsed: "$(step.duration)"
"#;
    let mut p = check_all(source).unwrap();
    round_trip("scalar types", &p);
    let i = p.types.iter().position(|t| t.name == "Data").unwrap();
    p.types[i].fields[1].default = Some(rcl_plan::Constant::Float(f64::INFINITY.to_bits()));
    assert!(p.validate().is_err());
    p.types[i].fields[1].default = None;
    for s in [
        "0000-01-01T00:00:00Z",
        "1900-02-29T00:00:00Z",
        "2000-02-30T00:00:00Z",
        "2000-02-29T24:00:00Z",
        "2000-02-29T00:00:60Z",
        "2000-02-29T00:00:00.1234567890Z",
        "2000-02-29T00:00:00.Z",
        "ø",
    ] {
        p.types[i].fields[2].default = Some(rcl_plan::Constant::Datetime(s.into()));
        assert!(p.validate().is_err(), "{s}");
    }
}

#[test]
fn conversions_reuse_value_rules_for_scalars_bytes_and_collections() {
    for source in [
        "output: convert[float, int](1) == 1.0",
        "output: (convert[bytes](value: \"hé\") |> hex.encode) == \"68c3a9\"",
        "output: convert[int](json.decode[any](\"3\")) == 3",
        "output: convert[float?](1) == 1.0",
        "output: convert[string?](null) is null",
        "output: convert[list[float], list[int]]([]) == []",
        "output: convert[list[list[string]]]([[1, 2]]) == [[\"1\", \"2\"]]",
        "output: convert[string](true) + convert[string](1s) == \"true1s\"",
        "output: convert[list[int]](json.decode[any](\"[1,2.0]\")) == [1,2]",
    ] {
        let plan = check_all(source).unwrap_or_else(|e| panic!("{source} {e:?}"));
        round_trip(source, &plan);
        let value = eval(plan.scenario.output.as_ref().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(value.as_bool(), Some(true), "{source}");
    }
}

#[test]
fn conversions_keep_type_errors_distinct_from_failed_values() {
    for (expr, code, word) in [
        ("convert[int](\"1\")", "RCL2301", "\"1\""),
        ("convert[int](true)", "RCL2301", "true"),
        ("convert[string]([1])", "RCL2301", "[1]"),
        ("[1] |> convert[string]", "RCL2302", "convert"),
        ("convert[list[int]]([\"1\"])", "RCL2301", "[\"1\"]"),
        ("convert[float](9007199254740993)", "RCL4006", "convert"),
        ("convert[int](42.7)", "RCL4006", "convert"),
        ("convert[string](hex.decode(\"ff\"))", "RCL4006", "convert"),
        ("convert[float]()", "RCL2203", "convert"),
        ("convert(1)", "RCL2305", "convert"),
        ("convert[int, bytes](\"abc\")", "RCL2301", "\"abc\""),
        ("convert[string, string?](null)", "RCL4006", "convert"),
        ("convert[int](unknown)", "RCL2001", "unknown"),
        ("convert[float,int,bytes](12)", "RCL2305", "bytes"),
        ("bind[int](1)", "RCL2301", "int"),
        ("convert[float, Bad](unknown)", "RCL2001", "unknown"),
    ] {
        let line = format!("output: {expr}");
        let d = &check_all(&line).unwrap_err()[0];
        assert_eq!(d.code.to_string(), code, "{line} {d:?}");
        assert_eq!(
            d.position.column as usize,
            1 + line.find(word).unwrap(),
            "{line} {d:?}"
        );
    }
}

#[test]
fn binding_requires_a_record_layout_and_a_compatible_source() {
    let source = "type Host:\n    name: string\nparam data: any\nparam hosts: map[string]\nparam other: Host\n";
    for expression in [
        "bind[Host](data)",
        "bind[Host](hosts)",
        "bind[Host, Host](value: other)",
        "data |> bind[list[map[Host?]]]",
        "bind[Host?](data)",
        "convert[any](other)",
    ] {
        let line = format!("{source}output: {expression}");
        let mut plan = check_all(&line).unwrap_or_else(|e| panic!("{expression} {e:?}"));
        round_trip(&line, &plan);
        plan.scenario.output.as_mut().unwrap().ty = Type::Bool;
        assert!(plan.validate().is_err(), "{expression}");
    }
    for (expression, code) in [
        ("bind[Host]([other])", "RCL2301"),
        ("[other] |> bind[Host]", "RCL2302"),
        ("bind[list[map[int]]](data)", "RCL2301"),
        ("bind[Host](data.missing)", "RCL2303"),
    ] {
        let line = format!("{source}output: {expression}");
        let d = &check_all(&line).unwrap_err()[0];
        assert_eq!(d.code.to_string(), code, "{line} {d:?}");
    }
}

#[test]
fn scalar_types_share_runtime_conversions_for_constants() {
    for (expr, expected) in [
        (r#"parse[float]("0.25") < parse[float]("1")"#, true),
        (
            r#"parse[datetime]("2024-02-29T04:05:06Z") != parse[datetime]("2024-02-29T05:05:06+01:00")"#,
            false,
        ),
    ] {
        let p = check_all(&format!("output: {expr}\n")).unwrap();
        let value = eval(p.scenario.output.as_ref().unwrap()).unwrap().unwrap();
        assert_eq!(value.as_bool(), Some(expected), "{expr}");
    }
    for (ty, bad) in [
        ("float", "NaN"),
        ("float", "1e309"),
        ("datetime", "2023-02-29T00:00:00Z"),
    ] {
        let errors = check_all(&format!("param x: {ty} = parse[{ty}](\"{bad}\")\n")).unwrap_err();
        assert_eq!(errors[0].code.to_string(), "RCL4006", "{bad}");
    }
}

#[test]
fn parameter_embeds_check_type_presence_and_conflicts_at_the_declaration() {
    for (source, code, at) in [
        (
            "type T[A]:\n    a: A\nparams:\n    embed T\n",
            "RCL2305",
            (4, 11),
        ),
        ("params:\n    embed T\n", "RCL2005", (2, 11)),
        ("params:\n    embed int\n", "RCL2301", (2, 11)),
        (
            "type T:\n    x: int = n\ntype Other:\n    n: int\nparams:\n    embed Other\n",
            "RCL2208",
            (2, 14),
        ),
        (
            "type T:\n    a?: int\nparams:\n    embed T\n",
            "RCL2301",
            (4, 11),
        ),
        (
            "type T:\n    a: int\nparams:\n    a: bool\n    embed T\n",
            "RCL2006",
            (5, 11),
        ),
        (
            "type T:\n    verbose: int\nparams:\n    embed T\n",
            "RCL2210",
            (4, 11),
        ),
        (
            "type T:\n    webPort: int\nparams:\n    embed T\n    web_port: int\n",
            "RCL2210",
            (5, 5),
        ),
    ] {
        let errors = check_all(source).unwrap_err();
        let d = &errors[0];
        assert_eq!(d.code.to_string(), code, "{source} {errors:?}");
        assert_eq!((d.position.line, d.position.column), at, "{source}");
    }
}

#[test]
fn parameter_embeds_keep_field_docs_defaults_and_order_across_multiple_records() {
    let source = r#"params:
    prefix: string = params.host
    embed Service
    owner: string

type Service:
    embed Base
    labels: list[string] = ["web"]

type Base:
    host: string
    ## Public port.
    httpPort: int = 400 + 43

output: [prefix, host, owner, labels[0]]
"#;
    let plan = check_all(source).unwrap();
    round_trip("embedded parameters", &plan);
    let names: Vec<_> = plan
        .command_line
        .iter()
        .map(|p| p.option.as_str())
        .collect();
    assert_eq!(names, ["prefix", "host", "http-port", "labels", "owner"]);
    let port = &plan.command_line[2];
    assert_eq!(port.doc.as_deref(), Some("Public port."));
    assert_eq!(port.default_text.as_deref(), Some("400 + 43"));
    assert!(!port.primary);
    let param = plan
        .scenario
        .params
        .iter()
        .find(|p| p.var == port.param)
        .unwrap();
    assert!(matches!(
        param.default.as_ref().unwrap().kind,
        ExprKind::Int { value: 443 }
    ));
}

#[test]
fn sessions_are_checked_where_they_are_declared_and_named() {
    let web = "sessions:\n    web: ssh host: \"a\", user: \"b\", agent: true";
    // The source, and the code, line and column of its first error.
    type Row = (String, Option<(&'static str, u32, u32)>);
    let rows: Vec<Row> = vec![
        (
            "sessions:\n    here: local\n\nhere.exec \"id\"\n".into(),
            None,
        ),
        (
            format!("{web}\n    root: sudo via: web\n\nroot.exec \"id\"\n"),
            None,
        ),
        ("session target: host\n".into(), Some(("RCL2006", 1, 9))),
        (format!("{web}\n    web: local\n"), Some(("RCL2006", 3, 5))),
        (
            "sessions:\n    x: nothing\n".into(),
            Some(("RCL2005", 2, 8)),
        ),
        (format!("{web}, colour: 1\n"), Some(("RCL2202", 2, 49))),
        (format!("{web}, port: 0\n"), Some(("RCL4005", 2, 55))),
        (format!("{web}, os: \"plan9\"\n"), Some(("RCL4005", 2, 53))),
        (
            "sessions:\n    web: ssh host: \"a\", agent: true\n".into(),
            Some(("RCL2203", 2, 5)),
        ),
        (
            "sessions:\n    web: ssh host: \"a\", user: \"b\"\n".into(),
            Some(("RCL2203", 2, 5)),
        ),
        (
            "sessions:\n    admin: sudo via: here\n    here: local\n".into(),
            Some(("RCL2009", 2, 22)),
        ),
        (
            format!("{web}\n\nweb.message \"x\"\n"),
            Some(("RCL2004", 4, 5)),
        ),
        (format!("{web}\n\nmessage web\n"), Some(("RCL2402", 4, 9))),
        ("message target\n".into(), Some(("RCL2402", 1, 9))),
        ("ssh.exec \"id\"\n".into(), Some(("RCL2203", 1, 1))),
        ("values: target: 1\n".into(), Some(("RCL2006", 1, 9))),
        // What the file declares comes before the names of the prelude.
        ("values: sudo: 1\noutput: sudo + 1\n".into(), None),
        (
            "values: sudo: 1\nsudo.exec \"id\"\n".into(),
            Some(("RCL2004", 2, 1)),
        ),
        (
            "param hosts: list[string]\nexec \"id\", each: local in hosts\n".into(),
            Some(("RCL2007", 2, 18)),
        ),
        (
            "param sudo: string\nsessions:\n    root: sudo\nroot.exec \"id\"\n".into(),
            None,
        ),
    ];
    for (source, want) in rows {
        match (check_all(&source), want) {
            (Ok(_), None) => {}
            (Err(errors), Some((code, line, column))) => {
                let d = &errors[0];
                assert_eq!(
                    (
                        d.code.to_string().as_str(),
                        d.position.line,
                        d.position.column
                    ),
                    (code, line, column),
                    "{source}: {d}"
                );
            }
            (got, want) => panic!("{source}: got {:?}, want {want:?}", got.err()),
        }
    }
    let plan = check_all(&format!("{web}\n\nweb.exec \"id\"\nexec \"id\"\n")).unwrap();
    let targets: Vec<_> = plan
        .scenario
        .steps
        .iter()
        .filter_map(|step| match step {
            rcl_plan::Step::Operation(op) => Some(op.target),
            _ => None,
        })
        .collect();
    assert_eq!(targets, [Some(plan.scenario.sessions[0].id), None]);
    round_trip("a step on a session", &plan);
}

#[test]
fn a_source_template_needs_the_project_loader() {
    let errors = check_all("template a:\n    source: \"./body.rclt\"\n").unwrap_err();
    assert_eq!(errors[0].code.to_string(), "RCL2104");
    assert_eq!((errors[0].position.line, errors[0].position.column), (2, 5));
}

/// A separator can hold another call of `join`. Its text is read once at each
/// depth, and not once for each of its places.
#[test]
fn separators_inside_of_separators_are_read_once() {
    let mut text = "\"\"".to_owned();
    for _ in 0..24 {
        text = format!("join([\"\", \"\", \"\", \"\", \"\"], {text})");
    }
    let source = format!("template t:\n    text: \"x$({text})\"\n\noutput: render(t)\n");
    check_all(&source).unwrap_or_else(|e| panic!("{e:?}"));
}

#[test]
fn an_insertion_beside_other_text_takes_one_line() {
    fn lines(expr: &rcl_plan::Expr, out: &mut Vec<(u32, u32)>) {
        if matches!(expr.kind, rcl_plan::ExprKind::Line { .. }) {
            out.push((expr.at.line, expr.at.column));
        }
        expr.children().into_iter().for_each(|e| lines(e, out));
    }
    // Each row: the lines of the text, and the dollar signs of the insertions
    // that are checked. The text starts at line 8 and column 9.
    let rows: [(&str, &[(u32, u32)]); 49] = [
        ("$a", &[]),
        ("  $(a)  ", &[]),
        ("x\n$a\ny", &[]),
        ("x$a", &[(8, 10)]),
        ("$(a).", &[(8, 9)]),
        ("$a$b", &[(8, 9), (8, 11)]),
        ("\t$a", &[(8, 10)]),
        ("$$$a", &[(8, 11)]),
        ("n = $n", &[]),
        ("x$(a if c else b)", &[(8, 10), (8, 10)]),
        // The literal ends the line before its insertion.
        ("x$(\"\\n$a\" if c else \"-$b\")", &[(8, 31)]),
        // A literal that an operator or `join` puts together with others.
        ("$(a + b)", &[]),
        ("x$(a + b)", &[(8, 10), (8, 10)]),
        ("$(\"u=\" + a)", &[(8, 9)]),
        ("$(a + \"\\n\")", &[]),
        ("x$(\"\\n\" + a)", &[]),
        ("x$(\"\\n\" + a)y", &[(8, 10)]),
        ("x$(join([\"\\nn $a\" for i in [n]], \"\"))", &[(8, 23)]),
        ("x$(join([\"$a\\n\" for i in [n]], \"\"))", &[(8, 19)]),
        ("$(join([\"$a\\n\" for i in [n]], \"\"))", &[]),
        ("$(join([a, b], \"\\n\"))", &[]),
        ("$([a, b] |> join(\"\\n\"))", &[]),
        ("$(join([a, b], \", \"))", &[(8, 9), (8, 9)]),
        ("x$(join([\"a\\n\" if c else \"b\"], \"\"))", &[]),
        ("x$(join([a, b] if c else [], \"\"))", &[(8, 10)]),
        // Fragments have lines of their own.
        ("$[[b]]\n  $a\n$[[b]]", &[]),
        ("$[[b]]\nx$a", &[(9, 10)]),
        // The author asks for the lines of `json`.
        ("x$(json([a], indent: 2))", &[]),
        ("x$([a] |> json(indent: 2))", &[]),
        ("x$(yaml(a))", &[(8, 10)]),
        // The nearest text of the neighbors decides, in the order of the list.
        ("$(join([a, \"\\nx\"], \"\"))", &[]),
        ("$(join([\"x\\n\", a, \"\\ny\"], \"\"))", &[]),
        ("$(join([\"x\", a, \"\\ny\"], \"\"))", &[(8, 9)]),
        ("$(join([\"\\nx\", b, a], \"\"))", &[(8, 9), (8, 9)]),
        ("$(join([a], \"x\"))", &[]),
        ("x$(join([a, b], \"\\n\"))", &[(8, 10)]),
        // The text of a call inside of another one, and beside a value.
        ("$(a + join([\"=\"], \"\"))", &[(8, 9)]),
        ("$(join([\"=\"], \"\") + a)", &[(8, 9)]),
        ("$(a + join([\"\\n\"], \"\"))", &[]),
        ("$(join([a, join([\"=\"], \"\")], \"\"))", &[(8, 9)]),
        (
            "$(a + join([\"=$b\" for i in [n]], \"\"))",
            &[(8, 9), (8, 23)],
        ),
        ("$(a + join([\"\\n=\" for i in [n]], \"-\"))", &[]),
        // The names of the arguments.
        ("$(join(items: [\"k=$a\"], separator: \"\"))", &[(8, 27)]),
        (
            "$(join(separator: \", \", items: [a, b]))",
            &[(8, 9), (8, 9)],
        ),
        ("$([a, b] |> join(separator: \", \"))", &[(8, 9), (8, 9)]),
        // An operand of `??`, and what stands beside it.
        ("$(o ?? \"none\")", &[]),
        ("x$(o ?? \"none\")", &[(8, 10)]),
        ("$(a + (o ?? \"=\"))", &[(8, 9)]),
        ("$((o ?? \"=\") + a)", &[(8, 9)]),
    ];
    for (text, want) in rows {
        let text = text.replace('\n', "\n        ");
        let source = format!(
            "template t:\n    param a: string\n    param b: string\n    param c: bool\n    param n: int\n    param o: string?\n    text: f|\n        {text}\n\noutput: render(t, \"\", \"\", true, 1, null)\n"
        );
        let plan = check_all(&source).unwrap_or_else(|e| panic!("{source}: {e:?}"));
        round_trip(&source, &plan);
        let mut got = Vec::new();
        lines(&plan.templates[0].body, &mut got);
        assert_eq!(got, want, "{source}");
    }
}

#[test]
fn pipeline_stages_use_the_same_plan_as_nested_calls() {
    for (stages, calls) in [
        ("raw |> trim |> len()", "len(trim(raw))"),
        ("raw |> trim() |> parse[int]", "parse[int](trim(raw))"),
        ("[] |> len[int]", "len[int]([])"),
        ("[1, 2] |> len", "len([1, 2])"),
        ("(raw |> trim) |> trim", "trim(trim(raw))"),
        (
            "\"  9 \" |> trim |> parse[int]()",
            "parse[int](trim(\"  9 \"))",
        ),
    ] {
        let plan = |expr: &str| check_all(&format!("param raw: string\noutput: {expr}\n")).unwrap();
        let p = plan(stages);
        round_trip(stages, &p);
        assert_eq!(
            without_positions(&p),
            without_positions(&plan(calls)),
            "{stages}"
        );
    }
}

#[test]
fn document_encoders_keep_data_types_and_named_defaults() {
    for source in [
        "output: json[float](1) == '1.0'",
        "output: json(1, indent: 0) == '1'",
        "output: json([1,null]) == '[1,null]'",
        "output: json(value: null) == 'null'",
        "output: json(map[int] {}) == '{}'",
        "output: json(indent: 16, value: true) == 'true'",
        "output: json[list[int]]([]) == '[]'",
        "output: yaml(1) == \"1\\n\"",
    ] {
        let plan = check_all(source).unwrap_or_else(|e| panic!("{source} {e:?}"));
        round_trip(source, &plan);
        let value = eval(plan.scenario.output.as_ref().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(value.as_bool(), Some(true), "{source}");
    }
}

#[test]
fn document_encoders_report_option_errors_and_unknown_input_types() {
    for (expr, code, word) in [
        ("json([])", "RCL2307", "[]"),
        ("json('x', 4)", "RCL2201", "4"),
        ("json(1, indent: -1)", "RCL4005", "json"),
        ("yaml(true, indent: 1)", "RCL2202", "indent"),
        ("json(3, indent: null)", "RCL2304", "null"),
        ("json[string](1)", "RCL2301", "1"),
        ("json[int, string](3)", "RCL2305", "string"),
        ("json(list: 's')", "RCL2202", "list"),
    ] {
        let line = format!("output: {expr}");
        let d = &check_all(&line).unwrap_err()[0];
        assert_eq!(d.code.to_string(), code, "{line} {d:?}");
        assert_eq!(
            d.position.column as usize,
            1 + line.find(word).unwrap(),
            "{line} {d:?}"
        );
    }
}

#[test]
fn document_encoder_plans_validate_default_and_explicit_slots() {
    let source = "param x: string?\noutput: json(x)";
    let mut plan = unfolded(source).unwrap();
    round_trip(source, &plan);
    let ExprKind::Call { args, .. } = &mut plan.scenario.output.as_mut().unwrap().kind else {
        panic!("call")
    };
    assert!(matches!(args[1].kind, ExprKind::Int { value: 0 }));
    args.pop();
    assert!(plan.validate().is_err());

    let source = "output: json(indent: 3, value: 'x')";
    let mut plan = unfolded(source).unwrap();
    let ExprKind::Call {
        argument_indices, ..
    } = &mut plan.scenario.output.as_mut().unwrap().kind
    else {
        panic!("call")
    };
    assert_eq!(argument_indices, &[1, 0]);
    argument_indices.clear();
    assert!(plan.validate().is_err());
}

#[test]
fn ordered_overloads_fold_the_common_type_and_compare_equal_inputs() {
    for source in [
        "output: min(1) == 1",
        "output: max(1, 0.1) == 1.0",
        "output: max[float]([1, 2]) == 2.0",
        "output: min(2.5, (1), 0, -2) == -2.0",
        "output: min(items: ['z','f']) == 'f'",
        "output: max(99999999999999999999, 2.0) > 3.0",
        "output: max(others: 4, first: 2) == 4",
        "output: min([1s,500ms]) == 500ms",
        "output: sha256(data: hex.decode('616263')) == sha256(text: 'abc')",
    ] {
        let plan = check_all(source).unwrap_or_else(|e| panic!("{source} {e:?}"));
        round_trip(source, &plan);
        let value = eval(plan.scenario.output.as_ref().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(value.as_bool(), Some(true), "{source}");
    }
}

#[test]
fn ordered_overloads_report_arity_common_type_bounds_and_signature() {
    for (expr, code, word) in [
        ("min()", "RCL2301", "min"),
        ("max(1, 'a')", "RCL2301", "'a'"),
        ("max(1.0, parse[int]('2'))", "RCL2301", "parse"),
        ("min([])", "RCL2307", "[]"),
        ("min([true])", "RCL2305", "min"),
        ("max[int]([])", "RCL4005", "max"),
        ("sha256(text: hex.decode('00'))", "RCL2301", "sha256"),
        ("sha256(3)", "RCL2301", "sha256"),
        ("true |> sha256", "RCL2302", "sha256"),
        ("min([true], [false])", "RCL2305", "min"),
    ] {
        let line = format!("output: {expr}");
        let d = &check_all(&line).unwrap_err()[0];
        assert_eq!(d.code.to_string(), code, "{line} {d:?}");
        assert_eq!(
            d.position.column as usize,
            1 + line.find(word).unwrap(),
            "{line} {d:?}"
        );
    }
}

#[test]
fn collection_calls_infer_elements_and_apply_expected_types() {
    for source in [
        "output: concat([], [1], [2], [3]) == [1, 2, 3]",
        "output: reverse[float]([1]) == [1.0]",
        "output: (at[float]([1], 0) ?? 0.0) == 1.0",
        "output: reverse([null, 2]) == [2, null]",
        "output: at(index: 3, items: [2]) is missing",
        "output: last(take([1], 0)) is missing",
        "output: first([null]) is null",
        "output: len(merge(map[int] {})) == 0",
        "output: unique([1, 3, 1, 2]) == [1, 3, 2]",
        "output: flatten(chunk([1, 2, 3], 2)) == [1, 2, 3]",
    ] {
        let plan = check_all(source).unwrap_or_else(|e| panic!("{source} {e:?}"));
        round_trip(source, &plan);
        let value = eval(plan.scenario.output.as_ref().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(value.as_bool(), Some(true), "{source}");
    }
    let source =
        "param x: list[int] = reverse([])\nparam y: map[string] = {}\noutput: [len(x), len(y)]";
    round_trip(source, &check_all(source).unwrap());
}

#[test]
fn an_unknown_type_comes_from_the_same_place_of_the_other_parts() {
    let head = "type Limits:\n    connections: int = 100\ntype Server:\n    labels: map[string]\n    limits?: Limits\nparam labels: map[string]\nparam sites: map[map[string]]\nparam limits: Limits? = null\nparam data: any\nparam c: bool\n";
    for expr in [
        // Each part gives the others what it knows.
        "[{a: {}, b: labels}, {a: labels, b: {}}]",
        "[{a: {}, b: 1}, {a: labels, b: null}, {a: {}, b: 2}]",
        "[[{}], [labels], []]",
        "[[[], [1]], []]",
        "[{}, null, labels]",
        "{a: [{}, labels]}",
        "{} if c else ({} if c else labels)",
        "[{} if c else {}, labels]",
        "[{a: {}} if c else {a: {}}, {a: labels}]",
        "sites[\"web\"] ?? {} ?? {}",
        "{} ?? labels",
        "[limits ?? {}, {}]",
        "[Server {labels: {}}, Server {labels: {}, limits: {}}]",
        // Every part of any is any.
        "[data, {}, {a: {}}, [{}]]",
        "data == {}",
        "{} != data",
        // A call takes a type parameter from its place.
        "[labels, merge({}, {})]",
        "labels == merge({}, {})",
        "[reverse([]), [1]]",
        "[{} for x in [1, 2]] == [labels]",
        "[[{} for x in [1, 2]], [labels]]",
        // Membership.
        "{tier: \"web\"} in [labels]",
        "{} in [labels]",
        "labels in [{}, {tier: \"web\"}]",
        "[] in [[1]]",
        // A map of a function before its type parameter is known.
        "merge({a: 1}, {b: null})",
        "merge(labels if c else {}, {tier: \"web\"})",
        "merge({a: \"x\"} if c else {}, {})",
        "merge(sites, {web: {}, db: labels})",
        "keys({\"a_$c\": 1})",
        "{a: 1} |> keys",
        "at({a: 1}, \"a\") ?? 2",
        "len[int]({})",
        "json[map[int]]({})",
        "json({a: 1, b: [{c: labels}, {c: {}}]})",
        "convert[map[string]](map[int] {a: 1})",
    ] {
        let source = format!("{head}output: {expr}\n");
        let plan = check_all(&source).unwrap_or_else(|e| panic!("{expr}: {e:?}"));
        plan.validate().unwrap_or_else(|e| panic!("{expr}: {e}"));
        round_trip(expr, &plan);
    }
    for (expr, code, column) in [
        ("[{a: {}}, {a: {}}]", "RCL2307", 6),
        ("[[], [[]]]", "RCL2307", 2),
        ("{a: {}, b: labels} == {a: {}, b: {}}", "RCL2307", 5),
        ("{} ?? null", "RCL2307", 1),
        ("null ?? {}", "RCL2307", 9),
        ("1 == {}", "RCL2301", 6),
        ("[1, {}]", "RCL2301", 5),
        ("[labels, {tier: \"web\"}]", "RCL2301", 10),
        ("[] in []", "RCL2307", 1),
        ("{tier: 1} in [labels]", "RCL2301", 8),
        ("merge(labels, {tier: \"a\"}, {tier: 1})", "RCL2301", 28),
        ("merge({a: {}}, {b: {}})", "RCL2307", 11),
        ("keys({key: unknown, key: 1}, 1)", "RCL2001", 12),
        ("flatten([{}])", "RCL2307", 10),
        ("first({a: 1})", "RCL2301", 7),
        ("json({a: {}})", "RCL2307", 10),
        ("concat([{}], [labels], [{tier: 1}])", "RCL2301", 24),
    ] {
        let source = format!("{head}output: {expr}\n");
        let errors = check_all(&source).unwrap_err();
        let d = &errors[0];
        assert_eq!(
            (d.code.to_string().as_str(), d.position.column),
            (code, column + 8),
            "{expr}: {errors:?}"
        );
    }
}

#[test]
fn nested_empty_collections_are_checked_in_polynomial_time() {
    for (open, inner, close) in [
        ("[", "{}", "]"),
        ("[[], ", "[]", "]"),
        ("[{a: ", "{}", "}, {}]"),
        ("({} if true else ", "{}", ")"),
        ("({} ?? ", "{}", ")"),
        ("merge({}, ", "{}", ")"),
        ("merge({a: ", "{}", "}, {})"),
    ] {
        let depth = 40;
        let expr = format!("{}{inner}{}", open.repeat(depth), close.repeat(depth));
        let start = std::time::Instant::now();
        check_all(&format!("output: {expr}\n")).unwrap_err();
        assert!(start.elapsed().as_secs() < 10, "{open}");
    }
}

#[test]
fn infer_nested_empty_collections_from_siblings_results_and_overloads() {
    for source in [
        "param m: map[int]\noutput: merge(m, {})",
        "param m: map[int]\noutput: merge(({}), m)",
        "param rows: list[list[int]] = reverse([[]])\noutput: rows",
        "param m: map[int] = merge({}, {})\noutput: m",
        "output: concat([[]], [[1]])",
        "output: concat([[1]], [[], []])",
        "output: [{}, merge(map[int] {}, {})]",
        "output: [map[int] {}, {}]",
        "output: at[int](items: {}, key: \"k\") is missing",
        "output: at[int](key: \"k\", items: ({})) is missing",
        "output: at[int]({}, \"k\") is missing",
        "output: at[float](items: [1], index: 0) is present",
        "output: {} |> merge(map[int] {})",
    ] {
        let plan = check_all(source).unwrap_or_else(|e| panic!("{source} {e:?}"));
        round_trip(source, &plan);
    }
}

#[test]
fn collection_calls_report_bindings_constraints_and_bounds() {
    for (expr, code, word) in [
        ("reverse(42)", "RCL2301", "42"),
        ("first([])", "RCL2307", "[]"),
        ("keys({})", "RCL2307", "{"),
        ("merge({}, unknown)", "RCL2001", "unknown"),
        ("merge({}, {})", "RCL2307", "{"),
        ("at[int](items: {}, index: 0)", "RCL2301", "at"),
        ("reverse([[], unknown])", "RCL2001", "unknown"),
        ("at([], 'no')", "RCL2301", "at"),
        ("sort([1, null])", "RCL2305", "sort"),
        ("sort[bool]([true])", "RCL2305", "bool"),
        ("1 |> take(2)", "RCL2302", "take"),
        ("take([1], -1)", "RCL4005", "take"),
        ("false and len(chunk([1], 0)) == 1", "RCL4005", "chunk"),
        ("first([1])", "RCL2303", "first"),
        ("concat([1], ['x'])", "RCL2301", "['x']"),
        ("concat([1])", "RCL2203", "concat"),
        ("reverse[NoSuchType](unknown)", "RCL2001", "unknown"),
    ] {
        let line = format!("output: {expr}");
        let d = &check_all(&line).unwrap_err()[0];
        assert_eq!(d.code.to_string(), code, "{line} {d:?}");
        assert_eq!(
            d.position.column as usize,
            1 + line.find(word).unwrap(),
            "{line} {d:?}"
        );
    }
}

#[test]
fn sort_by_passes_the_record_schema_and_preserves_input_order() {
    let source = "type Item:\n    name: string\n    size: int\n    flag: bool\n    rank?: int\n    weight: float?\nparam items: list[Item]\n";
    for expr in [
        "sortBy(items, \"size\")",
        "items |> sortBy(\"name\")",
        "sortBy[Item]([], \"name\")",
        "sortBy(field: \"na\" + \"me\", items: items)",
    ] {
        let s = format!("{source}output: {expr}");
        let plan = check_all(&s).unwrap_or_else(|e| panic!("{s} {e:?}"));
        round_trip(&s, &plan);
        let output = plan.scenario.output.as_ref().unwrap();
        let ExprKind::Call {
            function,
            args,
            argument_indices,
        } = &output.kind
        else {
            panic!("expected a sortBy call");
        };
        let item = Type::Record("Item".into());
        assert_eq!(rcl_plan::call_type(function, &output.ty), Some(&item));
        assert_eq!(output.ty, Type::list(item));
        assert!(!rcl_plan::valid_call(
            function,
            args,
            argument_indices,
            &Type::list(Type::Int)
        ));
        if expr.contains("field:") {
            assert_eq!(argument_indices, &[1, 0]);
            assert_eq!(args[0].ty, Type::String);
        }
    }
}

#[test]
fn sort_by_rejects_an_invalid_element_or_constant_key_at_its_source() {
    let source = "type Item:\n    name: string\n    size: int\n    flag: bool\n    rank?: int\n    weight: float?\nparam items: list[Item]\n";
    for (expr, code, word) in [
        (
            "sortBy(field: \"no\" + \"pe\", items: items)",
            "RCL2002",
            "\"no\"",
        ),
        ("sortBy(items, \"flag\")", "RCL2301", "\"flag\""),
        ("sortBy(items, \"rank\")", "RCL2301", "\"rank\""),
        ("sortBy(items, \"weight\")", "RCL2301", "\"weight\""),
        ("items |> sortBy(7)", "RCL2301", "7"),
        ("sortBy([1], \"size\")", "RCL2305", "sortBy"),
        ("sortBy[int]([1], \"size\")", "RCL2305", "int"),
        ("sortBy[Item?]([], \"size\")", "RCL2305", "Item?"),
    ] {
        let line = format!("output: {expr}");
        let d = &check_all(&format!("{source}{line}")).unwrap_err()[0];
        assert_eq!(d.code.to_string(), code, "{line} {d:?}");
        assert_eq!(d.position.line as usize, source.lines().count() + 1);
        assert_eq!(
            d.position.column as usize,
            line.find(word).unwrap() + 1,
            "{line} {d:?}"
        );
    }
}

#[test]
fn collection_calls_validate_permutations_and_variadic_tail_types() {
    let source = "output: take(count: 2, items: [3, 4, 5])";
    let mut bad = unfolded(source).unwrap();
    let ExprKind::Call {
        argument_indices, ..
    } = &mut bad.scenario.output.as_mut().unwrap().kind
    else {
        panic!("call")
    };
    assert_eq!(argument_indices, &[1, 0]);
    argument_indices.clear();
    assert!(bad.validate().is_err());
    let mut bad = unfolded("output: concat([1], [2], [3])").unwrap();
    let ExprKind::Call { args, .. } = &mut bad.scenario.output.as_mut().unwrap().kind else {
        panic!("call")
    };
    args[2] = unfolded("output: ['x']").unwrap().scenario.output.unwrap();
    assert!(bad.validate().is_err());
    for (expr, name, other) in [
        ("reverse([true])", "reverse", "sort"),
        ("reverse([1])", "reverse", "concat"),
        ("last([1]) is missing", "last", "keys"),
    ] {
        let plan = unfolded(&format!("output: {expr}")).unwrap();
        let data = plan
            .to_json()
            .replace(&format!("\"{name}\""), &format!("\"{other}\""));
        assert!(Plan::from_json(&data).is_err(), "{expr}");
    }
}

#[test]
fn format_checks_follow_argument_binding_and_preserve_missing_results() {
    for (expr, code, word) in [
        (
            r#"regex.matches(pattern: "(", text: text)"#,
            "RCL2310",
            "\"(\"",
        ),
        (r#"false and regex.matches(text, '(')"#, "RCL2310", "'('"),
        (r#"text |> regex.findAll('(')"#, "RCL2310", "'('"),
        (r#"regex.find(text, 'x')"#, "RCL2303", "regex.find"),
        (r#"version.lt(b: "1.a", a: text)"#, "RCL4005", "version.lt"),
        (r#"text |> version.gt("2.")"#, "RCL4005", "version.gt"),
        (r#"regex.matches(1, '(')"#, "RCL2301", "1"),
    ] {
        let line = format!("output: {expr}");
        let d = &check_all(&format!("param text: string\n{line}\n")).unwrap_err()[0];
        assert_eq!(d.code.to_string(), code, "{line} {d:?}");
        assert_eq!(
            d.position.column as usize,
            1 + line.find(word).unwrap(),
            "{line} {d:?}"
        );
    }
    for source in [
        r#"output: regex.find("a", "b") is missing"#,
        r#"output: version.eq("1.2", "1.02.0")"#,
        r#"output: regex.matches("a.", regex.escape("a."))"#,
    ] {
        let plan = check_all(source).unwrap();
        round_trip(source, &plan);
        let value = eval(plan.scenario.output.as_ref().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(value.as_bool(), Some(true), "{source}");
    }
}

#[test]
fn eager_calls_bind_by_name_and_reject_invalid_parameter_layouts() {
    let source = r#"output: join(separator: "-", items: ["one", "two"])"#;
    let plan = unfolded(source).unwrap();
    round_trip("named function arguments", &plan);
    let output = plan.scenario.output.as_ref().unwrap();
    assert_eq!(eval(output).unwrap().unwrap().as_str(), Some("one-two"));
    for indices in [vec![1], vec![1, 1], vec![1, 2], vec![], vec![0, 1]] {
        let mut bad = plan.clone();
        let ExprKind::Call {
            argument_indices, ..
        } = &mut bad.scenario.output.as_mut().unwrap().kind
        else {
            panic!("call")
        };
        assert_eq!(argument_indices, &[1, 0]);
        *argument_indices = indices.clone();
        assert!(bad.validate().is_err(), "{indices:?}");
    }
    let raw = plan.to_json();
    for other in ["unknown", "lower", "json.decode", "len", "split"] {
        let bad = raw.replace("\"join\"", &format!("\"{other}\""));
        assert!(Plan::from_json(&bad).is_err(), "{other}");
    }
}

#[test]
fn eager_calls_follow_source_order_in_the_folder_and_use_parameter_types() {
    for (expr, code, word) in [
        (
            r#"join(separator: hex.encode(hex.decode("z")), items: split("x", ""))"#,
            "RCL4006",
            "hex.decode",
        ),
        (
            r#"join(items: split("x", ""), separator: hex.encode(hex.decode("z")))"#,
            "RCL4005",
            "split",
        ),
        (r#"replace("a", new: "b", old: "")"#, "RCL4005", "replace"),
        (r#"join[int](badName)"#, "RCL2001", "badName"),
        (r#"join([unknown], ",", "x")"#, "RCL2001", "unknown"),
        (r#"join([1], bad: ",")"#, "RCL2202", "bad"),
        (r#"join[int]([], "")"#, "RCL2305", "int"),
        (
            r#"["x"] |> join(items: [], separator: "-")"#,
            "RCL2204",
            "items",
        ),
        (r#""a" |> join(",")"#, "RCL2302", "join"),
        (r#"join([1], ",")"#, "RCL2301", "1"),
        (r#"floor(n)"#, "RCL2301", "n)"),
    ] {
        let line = format!("output: {expr}");
        let d = &check_all(&format!("param n: int\n{line}\n")).unwrap_err()[0];
        assert_eq!(d.code.to_string(), code, "{line} {d:?}");
        assert_eq!(
            d.position.column as usize,
            1 + line.find(word).unwrap(),
            "{line} {d:?}"
        );
    }
    for (expr, expected) in [
        (r#"[] |> join(",")"#, ""),
        (r#""A,b" |> lower |> split(",") |> join("-")"#, "a-b"),
        (r#"replace(new: "z", old: "b", text: "abc")"#, "azc"),
        (r#""4869" |> hex.decode |> base64.encode"#, "SGk="),
        (r#"escape.url("a b")"#, "a%20b"),
    ] {
        let plan = check_all(&format!("output: {expr}\n")).unwrap();
        round_trip(expr, &plan);
        let value = eval(plan.scenario.output.as_ref().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(value.as_str(), Some(expected), "{expr}");
    }
}

#[test]
fn pipeline_diagnostics_follow_the_call_order_and_retain_positions() {
    for (expr, code, word) in [
        ("1 |> trim", "RCL2302", "trim"),
        ("\"a\" |> len |> trim", "RCL2302", "trim"),
        ("1 |> len", "RCL2302", "len"),
        ("[] |> trim", "RCL2302", "trim"),
        ("null |> trim", "RCL2302", "trim"),
        ("1 |> parse", "RCL2305", "parse"),
        ("1 |> parse[int]", "RCL2302", "parse"),
        ("\"a\" |> trim[int]", "RCL2305", "int"),
        ("\"a\" |> trim(2)", "RCL2201", "2"),
        ("\"a\" |> trim(extra: 2)", "RCL2202", "extra"),
        ("\"a\" |> trim(text: 2)", "RCL2204", "text"),
        ("\"a\" |> trim(missingName)", "RCL2001", "missingName"),
        ("\"a\" |> missingFunction", "RCL2003", "missingFunction"),
        ("\"a\" |> render(card)", "RCL2302", "render"),
        ("trim(1) |> trim", "RCL2301", "1"),
    ] {
        let source = format!("output: {expr}\n");
        let errors = check_all(&source).unwrap_err();
        assert_eq!(errors.len(), 1, "{source} {errors:?}");
        let d = &errors[0];
        assert_eq!(d.code.to_string(), code, "{source}");
        assert_eq!(
            d.position.column as usize,
            source.find(word).unwrap() + 1,
            "{source}"
        );
    }
}

#[test]
fn pipeline_depth_is_bounded_by_the_parser() {
    let source = format!("param raw: string\noutput: raw{}\n", " |> trim".repeat(120));
    let p = check_all(&source).unwrap();
    assert_eq!(p.scenario.output.as_ref().unwrap().ty, Type::String);
    let source = format!("param raw: string\noutput: raw{}\n", " |> trim".repeat(140));
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    assert_eq!(parsed.diagnostics[0].code.to_string(), "RCL1102");
}

#[test]
fn impossible_type_test_points_at_the_operator() {
    let errors = check_all("output: 1 is string\n").unwrap_err();
    assert_eq!(errors[0].code.to_string(), "RCL2306");
    assert_eq!(errors[0].position.column, 11);
}

/// The contracts with `stdin` of `exec` as a `bytes` argument with
/// `utf8: true`, as a module parameter with the marker `utf8` has it.
fn utf8_contracts(utf8: bool) -> Vec<Contract> {
    let mut contracts = contracts();
    let exec = contracts
        .iter_mut()
        .flat_map(|c| &mut c.operations)
        .find(|o| o.name == "exec")
        .unwrap();
    let stdin = exec.args.iter_mut().find(|a| a.name == "stdin").unwrap();
    stdin.ty = "bytes".into();
    stdin.utf8 = utf8;
    contracts
}

fn check_utf8(source: &str) -> Result<Plan, Vec<rcl_diag::Diagnostic>> {
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    let contracts = utf8_contracts(true);
    rcl_check::check(&parsed, &contracts, &Profile::all(&contracts))
}

#[test]
fn utf8_arguments_encode_text_once_and_keep_binary_inputs() {
    let source = r#"param text: string
param raw: bytes
param flag: bool

defaults for exec: stdin: text

exec "cat"
exec "cat", stdin: raw
exec "cat", stdin: "ok" if flag else text
exec "cat", stdin: base64.decode("AP8=")
"#;
    let plan = check_utf8(source).unwrap();
    round_trip("UTF-8 input", &plan);
    for (i, step) in plan.scenario.steps.iter().enumerate() {
        let Step::Operation(op) = step else { panic!() };
        let input = &op.args.iter().find(|a| a.name == "stdin").unwrap().value;
        assert_eq!(input.ty, Type::Bytes);
        let converted = matches!(&input.kind, ExprKind::Call {function, args, ..} if function == "convert" && args[0].ty == Type::String);
        assert_eq!(converted, i == 0 || i == 2);
    }
}

#[test]
fn utf8_arguments_keep_bytes_context_for_generic_results() {
    let source = r#"defaults for exec: stdin: first([]) ?? base64.decode("")
exec "cat"
exec "cat", stdin: first([]) ?? base64.decode("")
"#;
    let plan = check_utf8(source).unwrap();
    round_trip("inferred stdin bytes", &plan);
    for step in &plan.scenario.steps {
        let Step::Operation(op) = step else { panic!() };
        let input = &op.args.iter().find(|a| a.name == "stdin").unwrap().value;
        assert_eq!(input.ty, Type::Bytes);
    }
}

#[test]
fn utf8_arguments_obey_the_contract_and_report_the_original_position() {
    for (input, code) in [
        ("42", "RCL2301"),
        ("null", "RCL2304"),
        ("text", "RCL2304"),
        ("(42)", "RCL2301"),
        ("(null)", "RCL2304"),
        ("(text)", "RCL2304"),
    ] {
        let source = format!(
            "param text: string?\nparam bindings: map[string]\nexec \"cat\":\n    stdin: {input}\n"
        );
        let errors = check_utf8(&source).unwrap_err();
        assert_eq!(errors[0].code.to_string(), code, "{input} {errors:?}");
        assert_eq!(
            (errors[0].position.line, errors[0].position.column),
            (4, if input.starts_with('(') { 13 } else { 12 })
        );
    }
    let contracts = utf8_contracts(false);
    let parsed = rcl_syntax::parse("main.rcl", b"exec \"cat\", stdin: \"x\"\n");
    let errors = rcl_check::check(&parsed, &contracts, &Profile::all(&contracts)).unwrap_err();
    assert_eq!(errors[0].code.to_string(), "RCL2301");
}

/// A value that has the type of the argument stays, and a missing one leaves
/// an argument without a default unbound (language.md, sections 5.7 and 6.7).
#[test]
fn utf8_arguments_take_a_value_that_can_be_missing() {
    let source = r#"param bindings: map[string]
param data: bytes = convert[bytes]("x")
exec "cat", stdin: bindings["key"]
exec "cat", stdin: args.data
"#;
    let plan = check_utf8(source).unwrap();
    round_trip("utf8 arguments that can be missing", &plan);
}

#[test]
fn a_part_of_a_stream_that_is_missing_reaches_its_fallback() {
    let source = r#"param opt: string

exec "ask" as out:
    when: false

file "/a", content: (out.text if opt == "d" else "q") ?? "z"
file "/b", content: default("q" if opt == "d" else out.text, "z")
file "/c", content: (out.text) ?? "z"
exec "cat", stdin: out.text if opt == "d" else "q"
exec "cat", stdin: ((out.text if opt == "d" else "q") if opt != "e" else out.stderr) ?? "z"
"#;
    let plan = check_all(source).unwrap();
    round_trip("missing parts of streams", &plan);
    // No conversion reads the output without a test around it.
    let text = plan.to_json();
    for step in plan.scenario.steps.iter().skip(1) {
        let Step::Operation(operation) = step else {
            panic!("an operation");
        };
        let value = &operation.args.last().expect("an argument").value;
        assert!(!converts_missing(value, None), "{value:?}\n{text}");
    }
}

/// Whether `convert` gets an output of a step where no test says that it is
/// there. `there` is what the condition around the value tests.
fn converts_missing(value: &rcl_plan::Expr, there: Option<&rcl_plan::Expr>) -> bool {
    match &value.kind {
        ExprKind::Call { function, args, .. } if function == "convert" => {
            there != Some(&args[0]) && !matches!(args[0].kind, ExprKind::String { .. })
        }
        ExprKind::Conditional {
            condition,
            value,
            fallback,
        } => {
            let there = match &condition.kind {
                ExprKind::Test {
                    operand,
                    test: PresenceTest::Present,
                } => Some(operand.as_ref()),
                _ => None,
            };
            converts_missing(value, there) || converts_missing(fallback, None)
        }
        ExprKind::Binary { left, right, .. } => {
            converts_missing(left, None) || converts_missing(right, None)
        }
        ExprKind::Widen { value } => converts_missing(value, there),
        _ => false,
    }
}

#[test]
fn a_fallback_for_a_stream_converts_only_a_value_that_is_there() {
    let source = r#"exec "ask" as out:
    when: false

file "/a", content: out.text ?? "z"
file "/b", content: default(out.text, "z")
exec "cat", stdin: (out.text ?? out.stderr) ?? base64.decode("AP8=")
"#;
    let plan = check_all(source).unwrap();
    round_trip("fallbacks for streams", &plan);
    // The left part is a test of the value around its conversion.
    for step in plan.scenario.steps.iter().skip(1) {
        let Step::Operation(operation) = step else {
            panic!("an operation");
        };
        let mut fallbacks = operation
            .args
            .iter()
            .filter_map(|arg| match &arg.value.kind {
                ExprKind::Binary { left, .. } => Some(left),
                _ => None,
            });
        let mut left = fallbacks.next().expect("a fallback");
        while let ExprKind::Binary {
            left: inner, right, ..
        } = &left.kind
        {
            assert!(
                matches!(right.kind, ExprKind::Conditional { .. }),
                "{right:?}"
            );
            left = inner;
        }
        assert!(
            matches!(left.kind, ExprKind::Conditional { .. }),
            "{left:?}"
        );
    }
}

/// The expression that a stream argument reads, without the widening to
/// `stream`.
fn stream_source(expr: &rcl_plan::Expr) -> &rcl_plan::Expr {
    assert_eq!(expr.ty, Type::Stream);
    match &expr.kind {
        ExprKind::Widen { value } => value,
        _ => expr,
    }
}

#[test]
fn a_stream_argument_takes_bytes_text_and_streams() {
    let source = r#"param text: string
param raw: bytes
param flag: bool

defaults for exec: stdin: text

fs.stream "/a" as a

exec "cat"
exec "cat", stdin: raw
exec "cat", stdin: "ok" if flag else raw
exec "cat", stdin: base64.decode("AP8=")
exec "cat", stdin: first([]) ?? base64.decode("")
exec "cat", stdin: a.output if flag else "none"
file "/b", content: a.output
"#;
    let plan = check_all(source).unwrap();
    round_trip("streams", &plan);
    let inputs: Vec<_> = plan
        .scenario
        .steps
        .iter()
        .skip(1)
        .map(|step| {
            let Step::Operation(op) = step else { panic!() };
            let arg = op
                .args
                .iter()
                .find(|a| matches!(a.name.as_str(), "stdin" | "content"));
            stream_source(&arg.unwrap().value)
        })
        .collect();
    // A string gives its UTF-8 bytes, and bytes stay as they are.
    assert!(
        matches!(&inputs[0].kind, ExprKind::Call { function, args, .. } if function == "convert" && args[0].ty == Type::String && inputs[0].ty == Type::Bytes)
    );
    assert!(matches!(inputs[1].kind, ExprKind::Var { .. }) && inputs[1].ty == Type::Bytes);
    // Each branch of a choice gets the type stream.
    let ExprKind::Conditional {
        value, fallback, ..
    } = &inputs[2].kind
    else {
        panic!("{:?}", inputs[2]);
    };
    assert_eq!((&value.ty, &fallback.ty), (&Type::Stream, &Type::Stream));
    assert_eq!(
        (inputs[3].ty.clone(), inputs[4].ty.clone()),
        (Type::Bytes, Type::Bytes)
    );
    let ExprKind::Conditional {
        value, fallback, ..
    } = &inputs[5].kind
    else {
        panic!("{:?}", inputs[5]);
    };
    assert!(matches!(value.kind, ExprKind::Field { .. }));
    assert_eq!(stream_source(fallback).ty, Type::Bytes);
    assert!(matches!(inputs[6].kind, ExprKind::Field { .. }));
}

#[test]
fn a_stream_is_no_data() {
    for (source, code, at) in [
        // A value of a values block can be a stream, and keeps the rule.
        (
            "fs.stream \"/a\" as a\nvalues: s: a.output\nmessage s\n",
            "RCL2402",
            (3, 9),
        ),
        (
            "fs.stream \"/a\" as a\nvalues: s: a.output\nmessage \"$s\"\n",
            "RCL2402",
            (3, 11),
        ),
        (
            "fs.stream \"/a\" as a\nvalues: s: [a.output if true else \"x\"]\n",
            "RCL2402",
            (2, 13),
        ),
        (
            "fs.stream \"/a\" as a\nvalues: s: [\"x\", a.output]\n",
            "RCL2402",
            (2, 18),
        ),
        (
            "fs.stream \"/a\" as a\nvalues: s: a.output[0]\n",
            "RCL2402",
            (2, 12),
        ),
        (
            "fs.stream \"/a\" as a\nvalues: s: a.output is missing\n",
            "RCL2402",
            (2, 12),
        ),
        (
            "fs.stream \"/a\" as a\nvalues: s: default(a.output, \"x\")\n",
            "RCL2402",
            (2, 20),
        ),
        (
            "fs.stream \"/a\" as a\nexec \"cat\", when: a.output\n",
            "RCL2402",
            (2, 19),
        ),
        (
            "fs.stream \"/a\" as a\nvalues: s: a\nmessage json(s)\n",
            "RCL2402",
            (3, 14),
        ),
        ("param s: list[stream]\n", "RCL2402", (1, 15)),
        ("exec \"cat\", stdin: 1.5\n", "RCL2301", (1, 20)),
        ("exec \"cat\", stdin: [\"x\"]\n", "RCL2301", (1, 20)),
    ] {
        let errors = check_all(source).unwrap_err();
        assert_eq!(
            (
                errors[0].code.to_string().as_str(),
                (errors[0].position.line, errors[0].position.column)
            ),
            (code, at),
            "{source}: {errors:?}"
        );
    }
}

#[test]
fn a_stream_passes_through_choices_and_values() {
    let source = r#"param fresh: bool

fs.stream "/a" as a

fs.stream "/b" as b, when: fresh

values:
    picked: b.output ?? a.output
    copy: a
    either: (a.output if fresh else "none")

file "/c", content: picked
file "/d", content: copy.output
file "/e", content: either

fs.stream path, each: path in ["/x", "/y"]
"#;
    let plan = check_all(source).unwrap();
    round_trip("stream choices", &plan);
}

#[test]
fn command_and_script_blocks_do_not_take_fragments() {
    for (operation, key) in [("exec", "cmd"), ("sh", "script")] {
        let source = format!("{operation}:\n    {key}: f|\n        $[parts]\n");
        let diags = check_all(&source).unwrap_err();
        let d = &diags[0];
        assert_eq!(d.code.to_string(), "RCL2503", "{operation}: {diags:?}");
        assert_eq!((d.position.line, d.position.column), (3, 9));
    }
}

#[test]
fn collect_checks_local_types_and_result_shape() {
    let list = "param xs: list[int]\noutput: collect\n    each: i, x in xs\n    when: x != 0\n    item: i\n";
    let plan = check_all(list).unwrap();
    round_trip("collect list", &plan);
    let output = plan.scenario.output.as_ref().unwrap();
    assert_eq!(output.ty, Type::list(Type::Int));
    let ExprKind::Collect { first, element, .. } = &output.kind else {
        panic!("a collect plan")
    };
    assert_eq!(plan.variables[first.unwrap() as usize].ty, Type::Int);
    assert_eq!(plan.variables[*element as usize].ty, Type::Int);

    let map =
        "param xs: list[string]\noutput: collect\n    each: x in xs\n    key: x\n    item: x\n";
    let plan = check_all(map).unwrap();
    round_trip("collect map", &plan);
    assert_eq!(
        plan.scenario.output.as_ref().unwrap().ty,
        Type::map(Type::String)
    );

    let map_source = "param values: map[int]\noutput: collect\n    each: name, value in values\n    item: name\n";
    let plan = check_all(map_source).unwrap();
    round_trip("collect map source", &plan);
    assert_eq!(
        plan.scenario.output.as_ref().unwrap().ty,
        Type::list(Type::String)
    );

    let nested = "values:\n    offset: 1\n    rows: [[1, 2], [3]]\noutput: collect\n    each: row in rows\n    item: collect\n        each: x in row\n        item: x + offset\n";
    let plan = check_all(nested).unwrap();
    round_trip("nested collect", &plan);
    assert_eq!(
        plan.scenario.output.as_ref().unwrap().ty,
        Type::list(Type::list(Type::Int))
    );

    // An item that can be null has its own type, as an element of a list
    // has, if nothing expects another one.
    let exit = "exec [\"true\"] as r\n";
    for (item, want) in [
        (
            "[r.exitCode for x in [1]]",
            Type::list(Type::nullable(Type::Int)),
        ),
        (
            "collect\n    each: x in [\"a\"]\n    key: x\n    item: r.exitCode",
            Type::map(Type::nullable(Type::Int)),
        ),
    ] {
        let plan = check_all(&format!("{exit}output: {item}\n")).unwrap();
        round_trip("collect values that can be null", &plan);
        assert_eq!(plan.scenario.output.as_ref().unwrap().ty, want);
    }

    let later = "values:\n    selected: collect\n        each: later in [1]\n        item: later\nexec [\"true\"] as later\noutput: later.skipped\n";
    check_all(later).expect("a later result is outside the collect scope");

    let leaked =
        "values:\n    selected: collect\n        each: x in [1]\n        item: x\noutput: x\n";
    let diags = check_all(leaked).unwrap_err();
    assert_eq!(diags[0].code.to_string(), "RCL2001");

    for (source, code) in [
        (
            "output: collect\n    each: x in 1\n    item: x\n",
            "RCL2301",
        ),
        (
            "output: collect\n    each: x in [1]\n    when: x\n    item: x\n",
            "RCL2301",
        ),
        (
            "output: collect\n    each: x in [1]\n    key: x\n    item: x\n",
            "RCL2301",
        ),
        (
            "output: list[string] = collect\n    each: x in [1]\n    item: x\n",
            "RCL2301",
        ),
        (
            "output: collect\n    each: x, x in [1]\n    item: x\n",
            "RCL2006",
        ),
        (
            "param x: int\noutput: collect\n    each: x in [1]\n    item: x\n",
            "RCL2007",
        ),
        (
            "output: collect\n    each: x in [1]\n    item: null\n",
            "RCL2304",
        ),
        (
            "param y: int?\noutput: list[int] = [y for x in [1]]\n",
            "RCL2304",
        ),
    ] {
        let diags = check_all(source).unwrap_err();
        assert_eq!(diags[0].code.to_string(), code, "{source}: {diags:?}");
    }
}

/// Data and a typed record can leave out a field of `Host` that has a
/// default in the contract.
#[test]
fn the_fields_of_a_contract_type_have_its_defaults() {
    let plan = check_all("output: Host {name: \"a\"}\n").unwrap();
    round_trip("a record of a contract type", &plan);
    let host = plan.record("core/Host").unwrap();
    let defaults: Vec<_> = host.fields.iter().map(|f| f.default.clone()).collect();
    let want = [
        None,
        None,
        Some(Constant::Int(22)),
        None,
        Some(Constant::List(Vec::new())),
        Some(Constant::Map(Default::default())),
    ];
    assert_eq!(defaults, want);
}

/// A field keeps its limits in `partial[T]` and where a type embeds it. A
/// field of a declared type has none.
#[test]
fn the_fields_of_a_contract_type_have_its_limits() {
    let source = "type Port:\n    port: int\ntype Server:\n    embed Host\n    role: string\nparam raw: string\noutputs:\n    whole: json.decode[Host](raw)\n    part: json.decode[partial[Host]](raw)\n    server: json.decode[Server](raw)\n    own: json.decode[Port](raw)\n";
    let plan = check_all(source).unwrap();
    round_trip("limits of a contract type", &plan);
    let limits = |record: &str| -> Vec<_> {
        let record = plan.record(record).unwrap_or_else(|| panic!("no {record}"));
        let limited = record
            .fields
            .iter()
            .filter(|f| f.minimum.or(f.maximum).is_some());
        limited
            .map(|f| (f.name.as_str(), f.minimum, f.maximum))
            .collect()
    };
    let port = [("port", Some(1), Some(65535))];
    assert_eq!(limits("core/Host"), port);
    assert_eq!(limits("partial[core/Host]"), port);
    assert_eq!(limits("Server"), port);
    assert_eq!(limits("Port"), []);
}

/// The types of the prelude are declared in no file.
#[test]
fn a_contract_type_can_be_embedded_and_made_partial() {
    let server = "type Server:\n    embed Host\n    role: string\nparam raw: string\n";
    let plan = check_all(&format!("{server}output: json.decode[Server](raw)\n")).unwrap();
    let fields = |record: &str| -> Vec<_> {
        let fields = plan.record(record).unwrap().fields.iter();
        fields
            .map(|f| (f.name.clone(), f.optional, f.default.clone()))
            .collect()
    };
    let mut want = fields("core/Host");
    want.push(("role".into(), false, None));
    assert_eq!(fields("Server"), want);

    let source = "params:\n    ## Not the documentation of a field.\n    embed Inventory\noutput: [h.name for h in hosts]\n";
    let plan = check_all(source).unwrap();
    let [hosts] = &plan.scenario.params[..] else {
        panic!("{:?}", plan.scenario.params)
    };
    assert_eq!(plan.variables[hosts.var as usize].name, "hosts");
    assert_eq!(hosts.default, None);

    let part = "param raw: string\noutput: json.decode[partial[Host]](raw)";
    assert!(
        check_all(&format!("{part}.port ?? 0\n"))
            .unwrap()
            .scenario
            .output
            .is_some()
    );
    for (source, code) in [
        (
            format!("{server}output: json.decode[Server](raw).none\n"),
            "RCL2002",
        ),
        (format!("{part}.none\n"), "RCL2002"),
        (format!("{part}.port\n"), "RCL2303"),
        (
            "type Server:\n    embed Host\n    port: int\n".into(),
            "RCL2006",
        ),
    ] {
        let diags = check_all(&source).unwrap_err();
        assert_eq!(diags[0].code.to_string(), code, "{source}: {diags:?}");
    }
}

#[test]
fn collect_item_fields_keep_their_types_and_source_order() {
    let source = r#"param xs: map[int]
output: collect
    each: k, v in xs
    key: k
    item:
        value: v
        "display-name": k
        "cost$$": v + 1
"#;
    let plan = check_all(source).unwrap();
    round_trip("record in a map", &plan);
    let output = plan.scenario.output.as_ref().unwrap();
    let ExprKind::Collect { item, .. } = &output.kind else {
        panic!("a collect plan")
    };
    assert_eq!(output.ty, Type::map(item.ty.clone()));
    let record = plan.record(item.ty.record().unwrap()).unwrap();
    let fields = record
        .fields
        .iter()
        .map(|f| (f.name.as_str(), &f.ty))
        .collect::<Vec<_>>();
    assert_eq!(
        fields,
        [
            ("value", &Type::Int),
            ("display-name", &Type::String),
            ("cost$", &Type::Int)
        ]
    );

    let map = "output: list[map[int]] = collect\n    each: k in [\"a\"]\n    item:\n        k: 1\n";
    let plan = check_all(map).unwrap();
    round_trip("a typed map item", &plan);
    assert_eq!(
        plan.scenario.output.unwrap().ty,
        Type::list(Type::map(Type::Int))
    );
}

#[test]
fn collect_item_fields_report_key_and_value_errors_at_the_source() {
    for (fields, code, line, column) in [
        ("name: x\n        \"name\": x", "RCL2204", 5, 9),
        ("\"$x\": x", "RCL1204", 4, 9),
        ("label: typo", "RCL2001", 4, 16),
    ] {
        let source = format!("output: collect\n    each: x in [1]\n    item:\n        {fields}\n");
        let diags = check_all(&source).unwrap_err();
        assert_eq!(diags[0].code.to_string(), code, "{source}: {diags:?}");
        assert_eq!(
            (diags[0].position.line, diags[0].position.column),
            (line, column)
        );
    }
}

#[test]
fn signed_arithmetic_and_ordering_fold_like_the_runtime() {
    for (expr, want) in [
        ("-7 / 3", -2),
        ("-7 % 3", -1),
        ("7 % -3", 1),
        ("-(1 + 2) * 2 - 4", -10),
        ("-0o10", -8),
        ("-9223372036854775808", i64::MIN),
        ("-9223372036854775808 % -1", 0),
    ] {
        let p = check_all(&format!("output: {expr}\n")).unwrap();
        round_trip(expr, &p);
        let value = eval(p.scenario.output.as_ref().unwrap()).unwrap().unwrap();
        assert_eq!(value.as_int(), Some(want), "{expr}");
    }
    for (expr, want) in [
        ("1 < 2", true),
        ("2 <= 2", true),
        ("3 > 5", false),
        ("2 >= 3", false),
        (r#""a" < "ж""#, true),
        ("true or 1 / 0 < 2", true),
    ] {
        let p = check_all(&format!("output: {expr}\n")).unwrap();
        let value = eval(p.scenario.output.as_ref().unwrap()).unwrap().unwrap();
        assert_eq!(value.as_bool(), Some(want), "{expr}");
    }
}

#[test]
fn arithmetic_with_floats_durations_and_instants_uses_the_runtime_rules() {
    let folded = |expr: &str| {
        let p = check_all(&format!("output: {expr}\n")).unwrap();
        round_trip(expr, &p);
        eval(p.scenario.output.as_ref().unwrap()).unwrap().unwrap()
    };
    for (expr, want) in [
        ("1.25 + 0.25", 1.5),
        ("-1.25 - 0.25", -1.5),
        ("1.25 * 0.5", 0.625),
        ("1.0 / 4.0", 0.25),
    ] {
        assert_eq!(folded(expr).as_float(), Some(want));
    }
    assert_eq!(folded("-0.0").as_float().unwrap().to_bits(), 0);
    for (expr, want) in [
        ("1s500ms + 3ns", 1_500_000_003),
        ("1.5us - 2us", -500),
        ("-2ns * 3", -6),
        ("-3 * 2ns", -6),
        ("-5ns / 2", -2),
        ("-(1h30m)", -5_400_000_000_000),
        (
            r#"parse[datetime]("1970-01-01T00:00:00Z") - parse[datetime]("1970-01-01T00:00:01Z")"#,
            -1_000_000_000,
        ),
    ] {
        assert_eq!(folded(expr).as_duration(), Some(want), "{expr}");
    }
    assert_eq!(folded("-5s / 2s").as_int(), Some(-2));
    for (expr, want) in [
        (r#"parse[datetime]("1970-01-01T00:00:00Z") + 1ns"#, (0, 1)),
        (r#"1ns + parse[datetime]("1970-01-01T00:00:00Z")"#, (0, 1)),
        (
            r#"parse[datetime]("1970-01-01T00:00:00Z") - 1ns"#,
            (-1, 999_999_999),
        ),
    ] {
        assert_eq!(folded(expr).as_datetime(), Some(want), "{expr}");
    }
}

#[test]
fn arithmetic_with_floats_and_time_rejects_malformed_plans() {
    let mut p = unfolded("output: 1.5\n").unwrap();
    p.scenario.output.as_mut().unwrap().kind = ExprKind::Float {
        bits: f64::NAN.to_bits(),
    };
    assert!(p.validate().is_err());
    for expr in [
        "1.0 * 2.0",
        "3s / 1s",
        "1ns",
        "2 * 1ns",
        "-2ns",
        r#"1ns + parse[datetime]("1970-01-01T00:00:00Z")"#,
    ] {
        let mut p = unfolded(&format!("output: {expr}\n")).unwrap();
        p.scenario.output.as_mut().unwrap().ty = Type::Bool;
        assert!(p.validate().is_err(), "{expr}");
    }
}

#[test]
fn integer_literals_adapt_to_float_contexts() {
    let source = r#"type Data:
    ratio: float = -(2)

param ratio: float = 9007199254740993
param maybe: float? = (-1)
param c: bool = true
param vector: list[float?] = [1, null, -(2)]
output:
    values: [null, 1, (-2), ratio]
    reversed: [ratio, 2, null]
    optional: maybe ?? 0
    fallback: default(0, ratio)
    relation: ratio > (1)
    member: -1 in vector
    list: ratio in [1, 2]
    arithmetic: 1 + ratio * -(2)
    huge: 100000000000000000000000000 + ratio
    selected: 1 if c else ratio
    matchValue: match c
        true: 1
        else: ratio
"#;
    let p = check_all(source).unwrap();
    round_trip("float contexts", &p);
    let output = p.scenario.output.as_ref().unwrap();
    let ExprKind::Record { fields, .. } = &output.kind else {
        panic!("record output")
    };
    for i in [0, 1] {
        assert_eq!(fields[i].ty, Type::list(Type::nullable(Type::Float)));
    }
    for i in [2, 3, 7, 8, 9, 10] {
        assert_eq!(fields[i].ty, Type::Float, "field {i}");
    }
    for i in [4, 5, 6] {
        assert_eq!(fields[i].ty, Type::Bool);
    }
    for (expr, want) in [
        ("1 + 2.5", 3.5),
        ("2.5 - -(2)", 4.5),
        ("2 ?? 3.5", 2.0),
        ("default(2.5, 1)", 2.5),
        ("9007199254740993 + 0.0", 9007199254740992.0),
        ("9223372036854775808 + 0.0", 9223372036854775808.0),
    ] {
        let p = check_all(&format!("output: {expr}\n")).unwrap();
        let actual = eval(p.scenario.output.as_ref().unwrap()).unwrap().unwrap();
        assert_eq!(actual.as_float(), Some(want), "{expr}");
    }
}

#[test]
fn integer_literals_leave_octal_variables_and_subexpressions_alone() {
    for (expr, code) in [
        ("0o7 + 1.0", "RCL2306"),
        ("-0o7 == 1.0", "RCL2306"),
        ("n + 0.5", "RCL2306"),
        ("(1 + 2) * ratio", "RCL2306"),
        ("[-(1 + 1), 2.5]", "RCL2301"),
        ("[1, n, 2.5]", "RCL2301"),
        ("[0.5, 1, n]", "RCL2301"),
        ("[0o7, 0.5]", "RCL2301"),
        ("[[1], [0.5]]", "RCL2301"),
        ("default(1 + 1, ratio)", "RCL2301"),
        ("1 if c else 1 + 2.0 + n", "RCL2306"),
    ] {
        let source = format!("param n: int\nparam c: bool\nparam ratio: float\noutput: {expr}\n");
        let err = check_all(&source).unwrap_err();
        assert_eq!(err[0].code.to_string(), code, "{expr}");
    }
    let huge = "9".repeat(400);
    for declaration in [
        format!("param x: float = {huge}"),
        format!("output: [{huge}, 1.0]"),
    ] {
        let err = check_all(&format!("{declaration}\n")).unwrap_err();
        assert_eq!(err[0].code.to_string(), "RCL2308");
    }
}

#[test]
fn equality_converts_only_record_operands_paired_with_any() {
    for (expr, first) in [
        ("raw == item", false),
        ("other != raw", true),
        ("raw != groups", false),
        ("[item] == raw", true),
    ] {
        let source = format!(
            r#"type Item:
    name: string
    count?: int?
param item: Item
param other: Item?
param raw: any
param groups: map[list[Item?]]
param slots: map[int]?
output: {expr}
"#
        );
        let mut plan = check_all(&source).unwrap_or_else(|e| panic!("{expr}: {e:?}"));
        round_trip(expr, &plan);
        let ExprKind::Binary { left, right, .. } = &mut plan.scenario.output.as_mut().unwrap().kind
        else {
            panic!()
        };
        let value = if first { left } else { right };
        assert_eq!(value.ty, Type::Any);
        let ExprKind::Widen { value: inner } = &value.kind else {
            panic!()
        };
        assert!(inner.ty.contains_record());
        *value = inner.clone();
        assert!(plan.validate().is_err(), "{expr}");
    }
}

#[test]
fn equality_uses_the_peer_type_for_unknown_map_and_list_operands() {
    for comparison in [
        "slots == {}",
        "({}) != slots",
        "[{}] == [slots]",
        "[slots] != [{}]",
        "[[]] == [[1]]",
        "[[1]] == [[]]",
    ] {
        let source = format!("param slots: map[int]?\noutput: {comparison}\n");
        let plan = check_all(&source).unwrap_or_else(|e| panic!("{comparison}: {e:?}"));
        round_trip(comparison, &plan);
    }
    for source in ["{} == {}", "[] != {}"] {
        let errors = check_all(&format!("output: {source}\n")).unwrap_err();
        assert_eq!(errors[0].code.to_string(), "RCL2307");
        assert_eq!(errors[0].position.column, 9);
    }
}

/// Every comparison with `any` finds out once whether its literal operand
/// keeps its own type (language.md, section 8.8).
#[test]
fn nested_comparisons_with_any_are_checked_in_polynomial_time() {
    for (open, close) in [
        ("data == [", "]"),
        ("data == [1, \"a\", ", "]"),
        ("data == {a: [1, \"a\"], b: ", "}"),
        ("[1, \"a\", ", "] == data"),
        ("{a: 1, b: ", "} != data"),
    ] {
        let depth = 25;
        let expr = format!("{}true{}", open.repeat(depth), close.repeat(depth));
        let start = std::time::Instant::now();
        check_all(&format!("param data: any\noutput: {expr}\n"))
            .unwrap_or_else(|e| panic!("{open}: {e:?}"));
        assert!(start.elapsed().as_secs() < 10, "{open}");
    }
}

#[test]
fn a_policy_is_given_once_in_every_layout() {
    for (source, line, column) in [
        (
            "exec \"make\", policy: {attempts: 3, \"attempts\": 4}\n",
            1,
            36,
        ),
        (
            "exec \"make\":\n    policy:\n        attempts: 3\n        'attempts': 4\n",
            4,
            9,
        ),
        (
            "exec \"make\":\n    policy.attempts: 3\n    policy.attempts: 4\n",
            3,
            12,
        ),
        (
            "@[policy.attempts]: 3\n@[policy.attempts]: 4\nexec \"make\"\n",
            2,
            10,
        ),
        (
            "group \"A\":\n    policy: {timeout: 1m, timeout: 2m}\n    steps:\n        exec \"make\"\n",
            2,
            27,
        ),
    ] {
        let errors = check_all(source).unwrap_err();
        let at: Vec<_> = errors
            .iter()
            .map(|d| (d.code.to_string(), d.position.line, d.position.column))
            .collect();
        assert_eq!(at, [("RCL2204".to_owned(), line, column)], "{source}");
    }
}

#[test]
fn a_literal_operand_of_a_comparison_reports_its_own_errors() {
    let head = "param labels: map[string]\nparam data: any\nvalues:\n    size: {cpu: 1}\n";
    for (expr, code, column) in [
        // An anonymous record is a record type too.
        ("size == {cpu: \"1\"}", "RCL2301", 15),
        ("size == {memory: 1}", "RCL2002", 10),
        // The error of the left operand is the first, also if the right one
        // is checked before it.
        ("{tier: one} == two", "RCL2001", 8),
        ("[one] == labels.two.three", "RCL2001", 2),
        ("data == [1, one]", "RCL2001", 13),
        ("data == {a: 1, a: 2}", "RCL2204", 16),
        // An empty list takes the type of the other operand, whatever it is.
        ("[] != labels", "RCL2301", 1),
    ] {
        let errors = check_all(&format!("{head}output: {expr}\n")).unwrap_err();
        let first = errors
            .iter()
            .min_by_key(|d| (d.position.line, d.position.column))
            .expect("an error");
        assert_eq!(
            (first.code.to_string().as_str(), first.position.column),
            (code, column + 8),
            "{expr}: {errors:?}"
        );
    }
}

#[test]
fn equality_uses_field_types_and_optionality_inside_collections() {
    let source = "type A:\n    id: int\n    label?: string?\ntype B:\n    label?: string?\n    id: int = 0\nparam a: A\nparam b: B\nparam items: map[list[A]]\nparam other: map[list[B]]\noutput: [a == b, items != other]\n";
    round_trip(source, &check_all(source).unwrap());
    for invalid in [
        source.replace("id: int = 0", "id: float = 0"),
        source.replace("id: int = 0", "number: int = 0"),
        source.replace("id: int = 0", "id?: int"),
        source.replace("other: map[list[B]]", "other: map[list[B?]]"),
        source.replace("other: map[list[B]]", "other: map[map[B]]"),
    ] {
        let d = check_all(&invalid).unwrap_err();
        assert_eq!(d[0].code.to_string(), "RCL2306", "{invalid} {d:?}");
    }
    for source in [
        "output: map[int] {} == map[int] {}",
        "param a: map[int]?\nparam b: map[int]\noutput: a != b",
        "param a: map[int]?\noutput: a == null",
    ] {
        round_trip(source, &check_all(source).unwrap());
    }
}

#[test]
fn equality_rejects_duplicate_field_names_on_either_side() {
    let source = "type A:\n    x: int\n    y: int\ntype B:\n    x: int\n    y: int\nparam a: A\nparam b: B\n";
    for comparison in ["a == b", "b == a", "a != b", "b != a"] {
        let mut plan = check_all(&format!("{source}output: {comparison}")).unwrap();
        plan.validate().unwrap();
        let a = plan.types.iter_mut().find(|r| r.name == "A").unwrap();
        a.fields[1].name = "x".to_owned();
        assert!(plan.validate().is_err(), "{comparison}");
        let record = |name: &str| plan.types.iter().find(|r| r.name == name);
        let left = Type::Record("A".into());
        let right = Type::Record("B".into());
        assert!(!left.can_equal(&right, record));
        assert!(!right.can_equal(&left, record));
    }
}

#[test]
fn equality_plans_reject_incompatible_inputs_and_non_boolean_results() {
    let mut plan = check_all("param a: map[int]\noutput: a != a").unwrap();
    let mut bad = plan.clone();
    bad.scenario.output.as_mut().unwrap().ty = Type::Int;
    assert!(bad.validate().is_err());
    let ExprKind::Binary { right, .. } = &mut plan.scenario.output.as_mut().unwrap().kind else {
        panic!("comparison")
    };
    **right = check_all("output: 'x'").unwrap().scenario.output.unwrap();
    assert!(plan.validate().is_err());
}

#[test]
fn operand_diagnostics_select_types_then_presence_then_nullability() {
    let inputs = "type R:\n    n?: int\n    text?: string\nparam r: R\nparam m: map[int]\nparam n: int?\nparam xs: list[int]?\n";
    for (expr, code, word) in [
        ("m['a'] + 'x'", "RCL2306", "+"),
        ("r.text < 1", "RCL2306", "<"),
        ("-r.text", "RCL2306", "-"),
        ("n + r.n", "RCL2303", "r.n"),
        ("null * (r.n)", "RCL2303", "r.n"),
        ("r.n + m['a']", "RCL2303", "r.n"),
        ("n + 1", "RCL2304", "n"),
        ("r.n == 'x'", "RCL2306", "=="),
        ("r.n == 1", "RCL2303", "r.n"),
        ("r.text in xs", "RCL2306", "in"),
        ("r.n in xs", "RCL2303", "r.n"),
        ("1 in xs", "RCL2304", "xs"),
    ] {
        let line = format!("output: {expr}");
        let d = check_all(&format!("{inputs}{line}")).unwrap_err();
        assert_eq!(d.len(), 1, "{expr} {d:?}");
        assert_eq!(d[0].code.to_string(), code, "{line} {d:?}");
        assert_eq!(
            d[0].position.column as usize,
            1 + line.find(word).unwrap(),
            "{line} {d:?}"
        );
    }
    for expr in [
        "r.n is present and r.n > 0",
        "r.n is present and xs has value and r.n in xs",
        "n + m['a'] if n has value and m['a'] is present else 0",
    ] {
        let source = format!("{inputs}output: {expr}");
        round_trip(&source, &check_all(&source).unwrap());
    }
}

#[test]
fn arithmetic_diagnostics_select_the_operation_or_literal() {
    for (expr, code, offset) in [
        ("1 / 0", "RCL4002", 2),
        ("1.0 / 0.0", "RCL4002", 4),
        ("1.0 % 1.0", "RCL2306", 4),
        ("1.5ns", "RCL2308", 0),
        ("3000000h", "RCL2308", 0),
        ("1ns / 0s", "RCL4002", 4),
        ("1ns / 0", "RCL4002", 4),
        ("9223372036854775807ns + 1ns", "RCL4001", 22),
        ("2 * 9223372036854775807ns", "RCL4001", 2),
        ("1ns * 1ns", "RCL2306", 4),
        ("1.0 * 1s", "RCL2306", 4),
        ("-(1.0 / 0.0)", "RCL4002", 6),
        (r#"parse[float]("1e308") * 2.0"#, "RCL4003", 22),
        (
            r#"parse[datetime]("9999-12-31T23:59:59Z") + 1s"#,
            "RCL4001",
            40,
        ),
        ("10 % 0", "RCL4002", 3),
        ("-9223372036854775808 / -1", "RCL4001", 21),
        ("-(-9223372036854775808)", "RCL4001", 0),
        ("-9223372036854775808 - 1", "RCL4001", 21),
        ("-9223372036854775809", "RCL2308", 1),
        ("9223372036854775808", "RCL2308", 0),
        ("true < false", "RCL2306", 5),
        ("null < 1", "RCL2304", 0),
        ("1 >= null", "RCL2304", 5),
        ("null / false", "RCL2306", 5),
        ("-false", "RCL2306", 0),
        ("-null", "RCL2304", 1),
        (r#"1 - "a""#, "RCL2306", 2),
    ] {
        let errors = check_all(&format!("output: {expr}\n")).unwrap_err();
        assert_eq!(errors.len(), 1, "{expr}");
        assert_eq!(errors[0].code.to_string(), code, "{expr}");
        assert_eq!(errors[0].position.column, 9 + offset, "{expr}");
    }
}

#[test]
fn plans_reject_unsafe_operator_types() {
    for expr in [
        "1 < 2", "2 <= 2", "3 > 1", "4 >= 3", "2 / 1", "3 % 4", "1 - 2", "-2",
    ] {
        let good = unfolded(&format!("output: {expr}\n")).unwrap();
        let mut bad = good.clone();
        bad.scenario.output.as_mut().unwrap().ty = Type::String;
        assert!(bad.validate().is_err(), "{expr}");
        let mut bad = good;
        let operand = match &mut bad.scenario.output.as_mut().unwrap().kind {
            ExprKind::Neg { operand } | ExprKind::Binary { right: operand, .. } => operand,
            other => panic!("{other:?}"),
        };
        operand.ty = Type::Bool;
        assert!(bad.validate().is_err(), "{expr}");
    }
}

#[test]
fn nullable_values_keep_their_common_type_and_source_order() {
    let optional = Type::nullable(Type::Int);
    for (text, ty) in [
        ("[null, 1]", Type::list(optional.clone())),
        ("[1, (null)]", Type::list(optional.clone())),
        ("[null, null]", Type::list(Type::Null)),
        ("[[1], [null, 2]]", Type::list(Type::list(optional.clone()))),
        (
            "[[], null, [], [1]]",
            Type::list(Type::nullable(Type::list(Type::Int))),
        ),
        ("match true\n    true: null\n    else: 3", optional.clone()),
        ("match true\n    true: 3\n    else: null", optional.clone()),
    ] {
        let p = check_all(&format!("output: {text}\n")).unwrap();
        round_trip(text, &p);
        assert_eq!(p.scenario.output.as_ref().unwrap().ty, ty, "{text}");
    }

    let p = check_all("output: [[], null, [1], []]\n").unwrap();
    let value = eval(p.scenario.output.as_ref().unwrap()).unwrap().unwrap();
    let items = value.as_list().unwrap();
    assert!(items[0].as_list().unwrap().is_empty());
    assert!(items[1].is_null());
    assert_eq!(items[2].as_list().unwrap()[0].as_int(), Some(1));
    assert!(items[3].as_list().unwrap().is_empty());
}

#[test]
fn null_defaults_accept_both_alternatives_and_compare_as_values() {
    let source = "param a: int? = 1 + 2\nparam b: int? = null\nparam c: list[int?]? = []\nparam d: list[int?] = [null, 1, 2]\n\noutput: [a == null, null != b, a == 3]\n";
    let p = check_all(source).unwrap();
    round_trip("nullable parameters", &p);
    for (expr, expected) in [("null == null", true), ("null != null", false)] {
        let p = check_all(&format!("output: {expr}\n")).unwrap();
        let value = eval(p.scenario.output.as_ref().unwrap()).unwrap().unwrap();
        assert_eq!(value.as_bool(), Some(expected));
    }
}

#[test]
fn null_in_a_required_position_points_to_the_literal() {
    for line in [
        "param count: int = null",
        "param ports: list[int] = [80, (null)]",
        "output: null + 1",
        "output: 1 * null",
        "output: trim(null)",
    ] {
        let d = &check_all(&format!("{line}\n")).unwrap_err()[0];
        assert_eq!(d.code.to_string(), "RCL2304", "{line}");
        assert_eq!(
            d.position.column as usize,
            line.find("null").unwrap() + 1,
            "{line}"
        );
    }
    let errors = check_all("output: [1, null, \"two\"]\n").unwrap_err();
    assert_eq!(errors[0].code.to_string(), "RCL2301");
    assert_eq!(errors[0].position.column, 19);
}

#[test]
fn a_plan_cannot_widen_null_to_a_required_value() {
    let mut p = check_all("output: null\n").unwrap();
    p.scenario.output.as_mut().unwrap().ty = Type::Int;
    assert!(p.validate().is_err());

    let mut p = check_all("output: [null, 1]\n").unwrap();
    let ExprKind::List { items } = &mut p.scenario.output.as_mut().unwrap().kind else {
        panic!()
    };
    assert!(matches!(items[0].kind, ExprKind::Widen { .. }));
    items[0].ty = Type::Int;
    assert!(p.validate().is_err());
}

#[test]
fn every_spelling_of_a_title_and_of_args_gives_the_plan_of_the_block() {
    let block = "exec [\"make\"]:\n    title: \"Building\"\n    workdir: \"/src\"\n";
    let want = without_positions(&check_all(block).unwrap());
    for source in [
        "exec [\"make\"], title: \"Building\", workdir: \"/src\"\n",
        "@[title]: \"Building\"\nexec [\"make\"], workdir: \"/src\"\n",
        "exec:\n    title: \"Building\"\n    args:\n        cmd: [\"make\"]\n        workdir: \"/src\"\n",
        "exec [\"make\"], title: \"Building\", args.workdir: \"/src\"\n",
        "@[args.workdir]: \"/src\"\nexec [\"make\"], title: \"Building\"\n",
    ] {
        let plan = check_all(source).unwrap_or_else(|d| panic!("{source}: {d:?}"));
        assert_eq!(without_positions(&plan), want, "{source}");
    }
}

fn without_positions(plan: &Plan) -> String {
    plan.to_json()
        .lines()
        .map(|line| {
            if line.contains("\"at\": \"main.rcl:") {
                "<position>"
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn shorthand_single_checks_the_contract_before_the_limits() {
    fn install(ty: &str, min: usize, source: &str) -> Result<Plan, Vec<rcl_diag::Diagnostic>> {
        let contract = Contract::parse(&format!(
            r#"contract: 1
name: case
commands:
  install:
    primary: names
    changed: computed
    arguments:
      names:
        type: list[{ty}]
        required: true
        minItems: {min}
        single: true
      hosts:
        type: list[string]
"#
        ))
        .unwrap();
        let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
        let mut cs = contracts();
        cs.push(contract);
        rcl_check::check(&parsed, &cs, &Profile::all(&cs))
    }

    for (short, full) in [
        ("install \"curl\"\n", "install [\"curl\"]\n"),
        (
            "param x: string\ninstall x\n",
            "param x: string\ninstall [x]\n",
        ),
    ] {
        assert_eq!(
            without_positions(&install("string", 1, short).unwrap()),
            without_positions(&install("string", 1, full).unwrap())
        );
    }

    for (ty, source, len) in [
        ("string", "install (\"nginx\")\n", 1),
        ("string", "install [\"nginx\", \"curl\"]\n", 2),
        (
            "string",
            "defaults for install: names: \"curl\"\ninstall\n",
            1,
        ),
        ("list[int]", "param x: list[int]\ninstall x\n", 1),
        ("list[int]", "install [[1], [2]]\n", 2),
        ("list[int]", "install [[]]\n", 1),
        ("map[int]", "install:\n    names:\n        \"a\": 1\n", 1),
    ] {
        let plan = install(ty, 1, source).unwrap_or_else(|d| panic!("{source}: {d:?}"));
        round_trip(source, &plan);
        let Step::Operation(op) = &plan.scenario.steps[0] else {
            panic!("{source}")
        };
        let value = &op.args[0].value;
        assert_eq!(value.ty.to_string(), format!("list[{ty}]"));
        let ExprKind::List { items } = &value.kind else {
            panic!("{value:?}")
        };
        assert_eq!(items.len(), len);
    }

    for (source, code, at) in [
        ("install \"nginx\"\n", "RCL4005", (1, 9)),
        ("install []\n", "RCL4005", (1, 9)),
        ("install [80]\n", "RCL2301", (1, 10)),
        ("param x: string?\ninstall x\n", "RCL2304", (2, 9)),
        ("param x: list[string]?\ninstall x\n", "RCL2304", (2, 9)),
        // An argument that is required needs a value.
        (
            "param x: string = \"a\"\ninstall args.x\n",
            "RCL2303",
            (2, 9),
        ),
        (
            "install [\"a\", \"b\"], hosts: \"one\"\n",
            "RCL2301",
            (1, 28),
        ),
    ] {
        let errors = install("string", 2, source).unwrap_err();
        let d = &errors[0];
        assert_eq!(d.code.to_string(), code, "{source}: {d:?}");
        assert_eq!((d.position.line, d.position.column), at, "{source}: {d:?}");
    }
}

/// Every value of an argument with `single` that is assignable to its type is
/// the list, and only another value is one item (language.md, section 39.6).
#[test]
fn an_argument_with_single_takes_an_assignable_value_as_it_is() {
    let check = |ty: &str, source: &str| {
        let contract = Contract::parse(&format!(
            "contract: 1\nname: case\ncommands:\n  install:\n    changed: computed\n    arguments:\n      names:\n        type: {ty}\n        single: true\n"
        ))
        .unwrap();
        let source = format!(
            "param names: list[string]\nparam maybe: list[string]?\nparam c: bool\nparam one: string = \"x\"\ninstall names: {source}\n"
        );
        let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
        let mut cs = contracts();
        cs.push(contract);
        rcl_check::check(&parsed, &cs, &Profile::all(&cs))
    };
    // Each row: the type of the argument, a value, and the value that means
    // the same.
    for (ty, value, same) in [
        ("list[any]", "names", "(names)"),
        ("list[any]", "one", "[one]"),
        ("list[string?]", "names", "(names)"),
        ("list[float]", "1", "[1.0]"),
        ("list[float]", "1 if c else 2", "[1.0 if c else 2.0]"),
        ("list[float]", "[1] if c else [2]", "[1.0] if c else [2.0]"),
        ("list[list[string]]", "names", "[names]"),
        ("list[any]", "[] if c else []", "([] if c else [])"),
        ("list[map[int]]", "{a: 1}", "[{a: 1}]"),
        ("list[map[int]]", "{}", "[{}]"),
    ] {
        let [value, same] = [value, same].map(|source| {
            let plan = check(ty, source).unwrap_or_else(|d| panic!("{ty} {source}: {d:?}"));
            round_trip(source, &plan);
            without_positions(&plan)
        });
        assert_eq!(value, same, "{ty}");
    }
    // A value that can be missing leaves the argument unbound, alone and as
    // an item (section 5.7).
    for (ty, value) in [("list[string]", "args.one"), ("list[any]", "args.one")] {
        round_trip(value, &check(ty, value).unwrap());
    }
    for (ty, value, code) in [
        ("list[any]", "maybe", "RCL2304"),
        ("list[int]", "names", "RCL2301"),
        ("list[list[int]]", "[1, 2]", "RCL2301"),
    ] {
        let errors = check(ty, value).unwrap_err();
        assert_eq!(
            errors.len(),
            if value == "[1, 2]" { 2 } else { 1 },
            "{errors:?}"
        );
        assert_eq!(errors[0].code.to_string(), code, "{ty} {value}");
    }
}

#[test]
fn record_indexes_check_names_before_reading_absent_or_nullable_values() {
    let params = "type T:\n    x: int\nparam opt: T?\nparam table: map[T]\nparam key: string\n";
    for (expr, code, word) in [
        ("opt.bad", "RCL2002", "bad"),
        ("opt['bad']", "RCL2002", "'bad'"),
        ("opt['x']", "RCL2304", "opt"),
        ("opt[1]", "RCL2301", "1"),
        ("opt[key]", "RCL2208", "key"),
        ("table[key].bad", "RCL2002", "bad"),
        ("table[key]['x']", "RCL2303", "table"),
        ("params['no' + 'ne']", "RCL2002", "'no'"),
        ("params[('x' + 1)]", "RCL2306", "+"),
    ] {
        let line = format!("output: {expr}");
        let d = &check_all(&format!("{params}{line}")).unwrap_err()[0];
        assert_eq!(d.code.to_string(), code, "{line} {d:?}");
        assert_eq!(
            d.position.column as usize,
            1 + line.find(word).unwrap(),
            "{line} {d:?}"
        );
    }
}

#[test]
fn forwarding_uses_resolved_sources_and_respects_explicit_bindings() {
    let source = r#"type Source:
    id: int
    name?: string?
    size: string
    extra: bool
type Target:
    name: string? = "unknown"
    id: int
    size: int

param x: Source
values:
    copy: Target:
        forward config.item except [extra]
        size: 2
    config:
        item: x
output: copy
"#;
    let p = check_all(source).unwrap();
    round_trip("forward dependency and override", &p);
    for (change, code) in [
        ("forward x only [name]", "RCL2203"),
        ("forward x only [extra]", "RCL2202"),
        ("forward x only [missingName]", "RCL2205"),
        ("forward x except [missingName]", "RCL2205"),
        ("forward x.id", "RCL2205"),
        ("forward copy", "RCL2008"),
    ] {
        let invalid = source.replace("forward config.item except [extra]", change);
        let errors = check_all(&invalid).unwrap_err();
        assert_eq!(errors[0].code.to_string(), code, "{change} {errors:?}");
    }
}

#[test]
fn record_indexes_share_guards_and_order_defaults_by_the_resolved_field() {
    for source in [
        "param a: int = params['b']\nparam b: int = 3\noutput: a",
        "param a: int = params['na' + 'me']\nparam name: int = args['a'] ?? 0\noutput: a",
        "type T:\n    x?: int\nparam t: T\noutput: t.x if t['x'] is present else 0",
        "type T:\n    x?: int\nparam t: T\noutput: t['x'] if t.x is present else 0",
        "param a: int = 1\noutput: args['a'] if args.a is present else 0",
    ] {
        let plan = check_all(source).unwrap_or_else(|e| panic!("{source} {e:?}"));
        round_trip(source, &plan);
    }
    for source in [
        "param x: int = (params)['x']",
        "param x: int = params['y']\nparam y: int = x",
        "param x: bool = params is present",
    ] {
        let errors = check_all(source).unwrap_err();
        assert_eq!(errors[0].code.to_string(), "RCL2008", "{source} {errors:?}");
    }
}

#[test]
fn shorthand_output_uses_the_same_field_checks_as_an_explicit_read() {
    let source = r#"exec ["echo", "v1"] as site:
    output:
        version: result.text
        succeeded: "custom"

output:
    version: site.version
    explicit: site.output.version
    ok: site.succeeded
    label: site.output.succeeded
"#;
    let plan = check_all(source).unwrap();
    round_trip("result fields", &plan);
    let bracket = source.replace("site.version", "site['version']");
    round_trip(&bracket, &check_all(&bracket).unwrap());
    let explicit = source.replace("site.version", "site.output.version");
    assert_eq!(
        without_positions(&plan),
        without_positions(&check_all(&explicit).unwrap())
    );
    let output = plan.scenario.output.as_ref().unwrap();
    let ExprKind::Record { fields, .. } = &output.kind else {
        panic!("{output:?}")
    };
    assert_eq!(fields[0].ty, Type::String);
    assert_eq!(fields[1].ty, Type::String);
    assert_eq!(fields[2].ty, Type::Bool);
    assert_eq!(fields[3].ty, Type::String);
    for value in &fields[..2] {
        let ExprKind::Field { base, name, .. } = &value.kind else {
            panic!("{value:?}")
        };
        assert_eq!(name, "version");
        assert!(matches!(&base.kind, ExprKind::Field { name, .. } if name == "output"));
    }
    for (source, code, at) in [
        (
            "exec \"app\" as site:\n    when: false\n    output:\n        version: result.text\nmessage site.version\n",
            "RCL2303",
            (5, 9),
        ),
        (
            "exec \"app\" as site:\n    output:\n        version: result.text\nmessage site.name\n",
            "RCL2002",
            (4, 14),
        ),
        (
            "values:\n    site:\n        output.version: \"v1\"\nmessage site.version\n",
            "RCL2002",
            (4, 14),
        ),
    ] {
        let errors = check_all(source).unwrap_err();
        let d = &errors[0];
        assert_eq!(d.code.to_string(), code, "{source}: {d:?}");
        assert_eq!((d.position.line, d.position.column), at, "{source}: {d:?}");
    }
}

#[test]
fn match_patterns_have_the_subject_type_and_distinct_decoded_values() {
    for (source, code, at) in [
        ("output: match [1]\n    1: 2\n", "RCL2301", (1, 15)),
        ("output: match 1.5\n    1: 2\n", "RCL2301", (1, 15)),
        ("output: match 1\n    -1.5: 2\n", "RCL2301", (2, 5)),
        ("output: match true\n    -1: 2\n", "RCL2301", (2, 5)),
        ("output: match 1\n    1, 1: 2\n", "RCL2309", (2, 8)),
        ("output: match 0\n    -0: 0\n    0: 1\n", "RCL2309", (3, 5)),
        (
            "output: match 8\n    0o10: 1\n    8: 2\n",
            "RCL2309",
            (3, 5),
        ),
        (
            "output: match \"x\"\n    \"x\": 1\n    'x': 2\n",
            "RCL2309",
            (3, 5),
        ),
        (
            "output: match 0\n    -9223372036854775809: 2\n",
            "RCL2308",
            (2, 5),
        ),
        (
            "output: match 0\n    0: true\n    else: 2\n",
            "RCL2301",
            (3, 11),
        ),
        ("output: match 0\n    1: 1\n", "RCL4010", (1, 15)),
    ] {
        let errors = check_all(source).unwrap_err();
        let d = &errors[0];
        assert_eq!(d.code.to_string(), code, "{source} {errors:?}");
        assert_eq!(
            (d.position.line, d.position.column),
            at,
            "{source} {errors:?}"
        );
    }
}

#[test]
fn fallback_values_infer_types_and_bind_arguments() {
    for (expr, want) in [
        ("v ?? 3", Type::Int),
        ("v ?? null", Type::nullable(Type::Int)),
        ("default(v, 3)", Type::nullable(Type::Int)),
        ("default(fallback: 3, value: v)", Type::nullable(Type::Int)),
        ("v |> default(3)", Type::nullable(Type::Int)),
        ("default[int?](null, 1)", Type::nullable(Type::Int)),
        ("null ?? 5", Type::Int),
        ("[] ?? [1]", Type::list(Type::Int)),
        ("default([1], [])", Type::list(Type::Int)),
        ("[] |> default[list[int]]([])", Type::list(Type::Int)),
    ] {
        let p = check_all(&format!("param v: int? = null\noutput: {expr}\n")).unwrap();
        round_trip(expr, &p);
        assert_eq!(p.scenario.output.unwrap().ty, want, "{expr}");
    }
    for expr in ["[] ?? []", "default([], [])", "[] |> default([])"] {
        let p = check_all(&format!("output: list[int] = {expr}\n")).unwrap();
        round_trip(expr, &p);
        assert_eq!(p.scenario.output.unwrap().ty, Type::list(Type::Int));
    }
}

#[test]
fn fallback_constants_never_evaluate_an_unused_branch() {
    for expr in ["7 ?? 1 / 0", "default(7, parse[int](\"x\"))", "null ?? 7"] {
        let p = check_all(&format!("output: {expr}\n")).unwrap();
        let value = eval(p.scenario.output.as_ref().unwrap()).unwrap().unwrap();
        assert_eq!(value.as_int(), Some(7));
    }
    let p = check_all("output: default(null, 1 / 0)\n").unwrap();
    assert!(
        eval(p.scenario.output.as_ref().unwrap())
            .unwrap()
            .unwrap()
            .is_null()
    );
    for expr in [
        "null ?? parse[int](\"x\")",
        "parse[int](\"x\") ?? 7",
        "default(parse[int](\"x\"), 7)",
    ] {
        let errors = check_all(&format!("output: {expr}\n")).unwrap_err();
        assert_eq!(errors[0].code.to_string(), "RCL4006", "{expr}");
    }
}

#[test]
fn fallback_presence_follows_the_second_operand() {
    for expr in ["m[\"k\"] ?? 1", "default(m[\"k\"], 1)"] {
        check_all(&format!("param m: map[int]\noutput: {expr}\n")).unwrap();
    }
    for expr in ["m[\"a\"] ?? m[\"b\"]", "default(m[\"a\"], m[\"b\"])"] {
        let prefix = format!("param m: map[int]\nvalues: n: {expr}\n");
        let p = check_all(&format!("{prefix}output: n is missing\n")).unwrap();
        round_trip(expr, &p);
        let errors = check_all(&format!("{prefix}output: n + 1\n")).unwrap_err();
        assert_eq!(errors[0].code.to_string(), "RCL2303");
    }
}

#[test]
fn fallback_diagnostics_check_even_unselected_values() {
    for (expr, code, word) in [
        ("default(1)", "RCL2203", "default"),
        ("default(1, 2, 3)", "RCL2201", "3"),
        ("default(1, other: 2)", "RCL2202", "other"),
        ("1 |> default(value: 2, fallback: 3)", "RCL2204", "value"),
        ("default[int, bool](1, 2)", "RCL2305", "bool"),
        ("default(1, true)", "RCL2301", "true"),
        ("1 ?? false", "RCL2301", "false"),
        ("1 ?? absent", "RCL2001", "absent"),
        ("[] ?? []", "RCL2307", "[]"),
        ("7 |> default[string](\"a\")", "RCL2302", "default"),
        ("args.s |> trim", "RCL2303", "args"),
        ("trim(args.s)", "RCL2303", "args"),
    ] {
        let line = format!("output: {expr}");
        let errors = check_all(&format!("param s: string = \"\"\n{line}\n")).unwrap_err();
        let d = &errors[0];
        assert_eq!(d.code.to_string(), code, "{line}");
        assert_eq!(
            d.position.column as usize,
            1 + line.find(word).unwrap(),
            "{line}"
        );
    }
}

#[test]
fn fallback_plans_validate_both_sides_and_the_result() {
    for expr in ["v ?? 1", "default(v, 1)"] {
        let good = check_all(&format!("param v: int? = null\noutput: {expr}\n")).unwrap();
        for change in 0..3 {
            let mut p = good.clone();
            let out = p.scenario.output.as_mut().unwrap();
            let ExprKind::Binary { left, right, .. } = &mut out.kind else {
                panic!()
            };
            match change {
                0 => left.ty = Type::Bool,
                1 => right.ty = Type::String,
                _ => out.ty = Type::String,
            }
            assert!(p.validate().is_err());
        }
    }
}

#[test]
fn conditional_values_share_types_and_use_the_expected_branch_type() {
    for (expr, want) in [
        ("1 if enabled else null", Type::nullable(Type::Int)),
        ("null if enabled else 1", Type::nullable(Type::Int)),
        ("[] if enabled else [1]", Type::list(Type::Int)),
        ("[1] if enabled else []", Type::list(Type::Int)),
        ("2 if enabled else 3 if enabled else 4", Type::Int),
    ] {
        let p = check_all(&format!("param enabled: bool\noutput: {expr}\n")).unwrap();
        round_trip(expr, &p);
        assert_eq!(p.scenario.output.as_ref().unwrap().ty, want);
    }
    let p = check_all("param enabled: bool\noutput: list[int] = [] if enabled else []\n").unwrap();
    round_trip("typed conditional", &p);
    assert_eq!(p.scenario.output.unwrap().ty, Type::list(Type::Int));
}

#[test]
fn conditional_constants_evaluate_only_the_selected_branch() {
    for expr in ["7 if true else 1 / 0", "parse[int](\"x\") if false else 7"] {
        let p = check_all(&format!("output: {expr}\n")).unwrap();
        let value = eval(p.scenario.output.as_ref().unwrap()).unwrap().unwrap();
        assert_eq!(value.as_int(), Some(7));
    }
    // A constant within a dynamic conditional is checked on its own.
    for (expr, code, word) in [
        ("1 if 5 else 2", "RCL2301", "5"),
        ("1 if true else \"no\"", "RCL2301", "\"no\""),
        ("2 if true else unknown", "RCL2001", "unknown"),
        ("1 if enabled else 1 / 0", "RCL4002", "/"),
        ("1 if false else parse[int](\"x\")", "RCL4006", "parse"),
    ] {
        let line = format!("output: {expr}");
        let errors = check_all(&format!("param enabled: bool\n{line}\n")).unwrap_err();
        let d = &errors[0];
        assert_eq!(d.code.to_string(), code, "{line}");
        assert_eq!(
            d.position.column as usize,
            1 + line.find(word).unwrap(),
            "{line}"
        );
    }
}

#[test]
fn conditional_plans_validate_both_branches_and_the_condition() {
    let source = "param enabled: bool\noutput: 1 if enabled else 2\n";
    let good = check_all(source).unwrap();
    for change in 0..4 {
        let mut p = good.clone();
        let out = p.scenario.output.as_mut().unwrap();
        let ExprKind::Conditional {
            condition,
            value,
            fallback,
        } = &mut out.kind
        else {
            panic!()
        };
        match change {
            0 => condition.ty = Type::Int,
            1 => value.ty = Type::Bool,
            2 => fallback.ty = Type::Bool,
            _ => out.ty = Type::Bool,
        }
        assert!(p.validate().is_err());
    }
}

#[test]
fn match_constants_only_evaluate_the_selected_arm() {
    for (subject, pattern) in [("true", "true"), ("8", "0o10"), ("\"t\"", "\"t\"")] {
        let source =
            format!("output: match {subject}\n    {pattern}: 1\n    else: parse[int](\"x\")\n");
        let p = check_all(&source).unwrap();
        let chosen = eval(p.scenario.output.as_ref().unwrap()).unwrap().unwrap();
        assert_eq!(chosen.as_int(), Some(1));
    }
    let source = "param n: int\noutput: match n\n    0: 1\n    else: parse[int](\"x\")\n";
    let errors = check_all(source).unwrap_err();
    assert_eq!(errors[0].code.to_string(), "RCL4006");
    assert_eq!(errors[0].position.line, 4);
}

#[test]
fn match_arms_share_a_type_and_preserve_pattern_order() {
    let source = "param n: int\noutput: match n\n    -9223372036854775808, 0: []\n    else: [1]\n";
    let p = check_all(source).unwrap();
    round_trip("match", &p);
    let output = p.scenario.output.as_ref().unwrap();
    assert_eq!(output.ty, Type::list(Type::Int));
    let ExprKind::Match { label, arms, .. } = &output.kind else {
        panic!()
    };
    assert_eq!(label, "n");
    assert_eq!(
        arms[0].patterns,
        [
            rcl_plan::MatchPattern::Int(i64::MIN),
            rcl_plan::MatchPattern::Int(0)
        ]
    );
    assert!(arms[1].patterns.is_empty());
    let source =
        "param f: bool\noutput: match f\n    true: a: 1, b: false\n    else: b: true, a: 2\n";
    let records = check_all(source).unwrap();
    round_trip("match records", &records);
}

#[test]
fn list_indices_and_membership_use_checked_element_types() {
    for (expr, ty) in [
        ("xs[0]", Type::Int),
        ("[xs, xs][1][0]", Type::Int),
        ("[1, null][0]", Type::nullable(Type::Int)),
        ("xs[0] in xs", Type::Bool),
        ("3 not in []", Type::Bool),
        ("[] in [xs]", Type::Bool),
        ("null in [1, null]", Type::Bool),
        ("\"key\" in m", Type::Bool),
        ("\"key\" not in m", Type::Bool),
    ] {
        let p = check_all(&format!(
            "param xs: list[int]\nparam m: map[int?]\noutput: {expr}\n"
        ))
        .unwrap();
        round_trip(expr, &p);
        assert_eq!(p.scenario.output.as_ref().unwrap().ty, ty, "{expr}");
    }
}

#[test]
fn collection_access_reports_the_key_bracket_or_operator() {
    for (expr, code, word) in [
        ("xs[\"x\"]", "RCL2301", "\"x\""),
        ("m[1]", "RCL2301", "1"),
        ("42[0]", "RCL2306", "["),
        ("[1, 2][2]", "RCL4004", "[2]"),
        ("[1, 2][-1]", "RCL4004", "[-1]"),
        ("\"x\" in xs", "RCL2306", "in"),
        ("1 in [1, \"x\"]", "RCL2301", "\"x\""),
        ("\"x\" in \"x\"", "RCL2306", "in"),
        ("1 not in m", "RCL2306", "not"),
    ] {
        let line = format!("output: {expr}");
        let source = format!("param xs: list[int]\nparam m: map[int]\n{line}\n");
        let errors = check_all(&source).unwrap_err();
        let d = &errors[0];
        assert_eq!(d.code.to_string(), code, "{line}");
        assert_eq!(d.position.line, 3);
        assert_eq!(
            d.position.column as usize,
            1 + line.find(word).unwrap(),
            "{line}"
        );
    }
    check_all("output: false and [1, 2][2] == 1\n").unwrap();
}

#[test]
fn invalid_collection_plans_are_rejected_before_native_calls() {
    for expr in ["xs[n]", "n in xs", "\"key\" in m"] {
        let source =
            format!("param xs: list[int]\nparam n: int\nparam m: map[int]\noutput: {expr}\n");
        let good = check_all(&source).unwrap();
        for change in 0..3 {
            let mut p = good.clone();
            let out = p.scenario.output.as_mut().unwrap();
            let ExprKind::Binary { left, right, .. } = &mut out.kind else {
                panic!("{expr}")
            };
            match change {
                0 => left.ty = Type::Bool,
                1 => right.ty = Type::Bool,
                _ => out.ty = Type::String,
            }
            assert!(p.validate().is_err(), "{expr} with change {change}");
        }
    }
}

#[test]
fn malformed_match_plans_are_rejected_before_codegen() {
    let good = check_all("param n: int\noutput: match n\n    0: 1\n    else: 2\n").unwrap();
    for change in 0..7 {
        let mut p = good.clone();
        let ExprKind::Match { subject, arms, .. } = &mut p.scenario.output.as_mut().unwrap().kind
        else {
            panic!()
        };
        match change {
            0 => arms.clear(),
            1 => arms[0].patterns.clear(),
            2 => arms[1].patterns.push(rcl_plan::MatchPattern::Int(0)),
            3 => arms[0].patterns[0] = rcl_plan::MatchPattern::Bool(false),
            4 => arms[1].value.ty = Type::Bool,
            5 => subject.ty = Type::list(Type::Int),
            _ => arms.push(arms[0].clone()),
        }
        assert!(p.validate().is_err(), "edit {change}");
    }
}

#[test]
fn exec_read_matches_an_explicit_assertion_before_defaults() {
    for (short, long) in [
        (
            "exec.read \"git rev-parse HEAD\" as rev\noutput: rev.text\n",
            "exec \"git rev-parse HEAD\" as rev, readOnly: true\noutput: rev.text\n",
        ),
        (
            "target.exec.read [\"test\", \"-e\", \"path\"] as f, okCodes: [1], when: true\noutput: f.exitCode ?? 0\n",
            "exec [\"test\", \"-e\", \"path\"] as f, readOnly: true, okCodes: [1], when: true\noutput: f.exitCode ?? 0\n",
        ),
        (
            "exec.read cmd: [\"true\"]\n",
            "exec readOnly: true, cmd: [\"true\"]\n",
        ),
    ] {
        for defaults in ["", "defaults for exec: readOnly: false, workdir: \"/\"\n"] {
            let a = check_all(&format!("{defaults}{short}")).unwrap();
            let b = check_all(&format!("{defaults}{long}")).unwrap();
            round_trip("exec.read", &a);
            assert_eq!(without_positions(&a), without_positions(&b));
        }
    }
}

/// `sh` is performed as an `exec`, and the plan holds that `exec`
/// (operations.md, section 3.7).
#[test]
fn a_script_is_the_exec_of_its_shell() {
    let rows = [
        (
            "a script without insertions",
            "sh \"make && make install\" as built, readOnly: true, okCodes: [0, 2]\noutput: built.text\n",
            "exec [\"sh\", \"-e\", \"-c\", \"make && make install\"] as built, readOnly: true, okCodes: [0, 2]\noutput: built.text\n",
        ),
        (
            "a constant expression",
            "sh \"echo a\" + \" b\"\n",
            "exec [\"sh\", \"-e\", \"-c\", \"echo a b\"]\n",
        ),
        (
            "the text of each value is a variable",
            "param name: string\nparam pause: duration\nsh \"echo $name; sleep $pause $(1 + 2)\"\n",
            "param name: string\nparam pause: duration\nexec [\"sh\", \"-e\", \"-c\", 'echo \"${rcl_1}\"; sleep \"${rcl_2}\" \"${rcl_3}\"']:\n    env: rcl_1: name, rcl_2: \"$pause\", rcl_3: \"3\"\n",
        ),
        (
            "a variable replaces the entry with its name",
            "param name: string\nsh \"echo $name\":\n    env: rcl_1: \"old\", LANG: \"C\"\n",
            "param name: string\nexec [\"sh\", \"-e\", \"-c\", 'echo \"${rcl_1}\"']:\n    env: rcl_1: name, LANG: \"C\"\n",
        ),
        (
            "the entries stand before the script",
            "param name: string\nsh:\n    env: LANG: \"C\"\n    workdir: name\n    script: \"echo $name\"\n",
            "param name: string\nexec:\n    env: LANG: \"C\", rcl_1: name\n    workdir: name\n    cmd: [\"sh\", \"-e\", \"-c\", 'echo \"${rcl_1}\"']\n",
        ),
        (
            "the defaults of the file",
            "param name: string\ndefaults for sh:\n    shell: \"bash\"\n    env: LANG: \"C\"\n\nsh \"echo $name\"\n",
            "param name: string\nexec [\"bash\", \"-e\", \"-c\", 'echo \"${rcl_1}\"']:\n    env: rcl_1: name, LANG: \"C\"\n",
        ),
    ];
    for (name, script, process) in rows {
        let script = check_all(script).unwrap_or_else(|d| panic!("{name}: {d:?}"));
        let process = check_all(process).unwrap_or_else(|d| panic!("{name}: {d:?}"));
        round_trip(name, &script);
        assert_eq!(
            without_positions(&script),
            without_positions(&process),
            "{name}"
        );
    }
}

/// The variables of a script win over the entries with their names, also
/// where the run computes the names.
#[test]
fn the_variables_of_a_script_join_a_computed_environment() {
    let inputs = "param name: string\nparam vars: map[string] = map[string] {}\nparam shell: string = \"\"\n";
    for (source, indices, missing) in [
        (
            "sh:\n    env: vars\n    script: \"echo $name\"\n",
            &[][..],
            false,
        ),
        (
            "sh:\n    env: \"$name\": \"x\"\n    script: \"echo $name\"\n",
            &[],
            false,
        ),
        ("sh \"echo $name\":\n    env: vars\n", &[1, 0], false),
        (
            "sh:\n    env: args.vars\n    script: \"echo $name\"\n    shell: args.shell\n",
            &[],
            true,
        ),
    ] {
        let plan = check_all(&format!("{inputs}{source}")).unwrap_or_else(|d| panic!("{d:?}"));
        round_trip(source, &plan);
        let op = operation(&plan, 0);
        let arg = |name: &str| &op.args.iter().find(|a| a.name == name).unwrap().value;
        let ExprKind::Call {
            function,
            args,
            argument_indices,
        } = &arg("env").kind
        else {
            panic!("{source}: a call");
        };
        assert_eq!(
            (function.as_str(), &argument_indices[..]),
            ("merge", indices)
        );
        let (given, own) = if indices.is_empty() {
            (&args[0], &args[1])
        } else {
            (&args[1], &args[0])
        };
        let ExprKind::Map { entries } = &own.kind else {
            panic!("{source}: a map");
        };
        assert_eq!(entries.len(), 1, "{source}");
        let ExprKind::List { items } = &arg("cmd").kind else {
            panic!("{source}: a list");
        };
        // A value that is missing leaves the default of the argument.
        for value in [given, &items[0]] {
            let falls_back = matches!(
                value.kind,
                ExprKind::Binary {
                    op: rcl_plan::BinaryOp::Default,
                    ..
                }
            );
            assert_eq!(falls_back, missing, "{source}: {value:?}");
        }
    }
}

/// A computed shell can be empty, and any other error of `cmd` is one of
/// the script.
#[test]
fn the_command_of_a_script_has_the_place_of_what_can_fail() {
    for (source, column) in [
        ("sh \"echo\"\n", 4),
        ("sh \"echo\", shell: \"bash\"\n", 4),
        ("sh \"echo\", shell: params.shell\n", 19),
    ] {
        let plan = check_all(&format!("param shell: string\n{source}")).unwrap();
        let Step::Operation(op) = &plan.scenario.steps[0] else {
            panic!("an operation")
        };
        let cmd = op.args.iter().find(|a| a.name == "cmd").unwrap();
        assert_eq!((cmd.at.line, cmd.at.column), (2, column), "{source}");
    }
}

#[test]
fn forward_gives_no_script() {
    let source = "param script: string\nparam workdir: string\n";
    let d = &check_all(&format!("{source}sh:\n    forward params\n")).unwrap_err()[0];
    assert_eq!(d.code.to_string(), "RCL2208");
    assert_eq!((d.position.line, d.position.column), (4, 13));
    check_all(&format!("{source}sh \"make\":\n    forward params\n")).unwrap();
}

/// A path is not empty and has no U+0000 (operations.md, section 2). The
/// operation tests a computed value.
#[test]
fn a_constant_path_is_not_empty() {
    for (step, column) in [
        ("fs.read \"\"", 9),
        ("fs.stat \"\"", 9),
        ("directory \"\"", 11),
        ("file \"\", content: \"x\"", 6),
        ("file \"/a\", backup: \"\", content: \"x\"", 20),
        ("link \"/a\", to: \"\"", 16),
        ("exec \"make\", workdir: \"\"", 23),
        ("sh \"make\", workdir: \"\"", 21),
        ("probe \"make\", creates: \"\"", 24),
        ("random.string 8, path: \"\"", 24),
        ("fs.read \"a\\u0000b\"", 9),
    ] {
        let errors = check_all(&format!("{step}\n")).unwrap_err();
        assert_eq!(errors.len(), 1, "{step}: {errors:?}");
        let d = &errors[0];
        assert_eq!(d.code.to_string(), "RCL4005", "{step}");
        assert_eq!(d.position.column, column, "{step}");
    }
    check_all("param p: string\nfs.read p\n").unwrap();
}

/// Only a module of `std/` has the argument `code` of `fail` (operations.md,
/// section 5), so nothing in a project gives it a value.
#[test]
fn a_project_never_binds_the_code_of_fail() {
    for param in ["string = \"RCL5101\"", "string = \"blue\"", "int = 7"] {
        for step in [
            "fail \"x\" forward params",
            "fail \"x\":\n    forward params",
        ] {
            let source = format!("param code: {param}\n{step}\n");
            let plan = check_all(&source).unwrap();
            let args = &operation(&plan, 0).args;
            assert!(args.iter().all(|a| a.name == "text"), "{source}: {args:?}");
        }
    }
    let param = "param code: string = \"RCL5101\"\n";
    for (step, at) in [
        ("fail \"x\" code: \"RCL5101\"\n", (2, 10)),
        ("fail \"x\" forward params only [code]\n", (2, 31)),
        (
            "defaults for fail: args.code: \"RCL5101\"\nfail \"x\"\n",
            (2, 25),
        ),
        (
            "defaults for fail:\n    args: {code}\nfail \"x\"\n",
            (3, 12),
        ),
        (
            "defaults for fail:\n    code: \"RCL5101\"\nfail \"x\"\n",
            (3, 5),
        ),
    ] {
        let errors = check_all(&format!("{param}{step}")).unwrap_err();
        assert_eq!(errors.len(), 1, "{step}: {errors:?}");
        let d = &errors[0];
        assert_eq!(d.code.to_string(), "RCL2202", "{step}");
        assert_eq!((d.position.line, d.position.column), at, "{step}");
    }
}

/// The engine accepts every exit code and adds `ok` for the form `probe`
/// (operations.md, section 3.8).
#[test]
fn a_probe_is_a_form_of_exec() {
    let source =
        "probe \"id app\" as account, creates: \"/x\", when: true\noutput: account.ok ?? false\n";
    let plan = check_all(source).unwrap();
    round_trip("probe", &plan);
    let Step::Operation(op) = &plan.scenario.steps[0] else {
        panic!("an operation")
    };
    assert_eq!(op.contract, "core/exec");
    assert_eq!(op.form, Some(rcl_plan::Form::Probe));
    assert_eq!(op.result_type, Type::Record("core/probe.result".into()));
    let args: Vec<&str> = op.args.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(args, ["cmd", "creates"]);
    assert!(plan.to_json().contains("\"form\": \"probe\""));

    let plan = check_all("exec.read \"id app\"\n").unwrap();
    let Step::Operation(op) = &plan.scenario.steps[0] else {
        panic!("an operation")
    };
    assert_eq!(op.form, None);
}

/// The output of a step without a type has the type of its value, also a
/// nullable one.
#[test]
fn an_output_of_a_step_can_be_null() {
    let int = Type::nullable(Type::Int);
    for (source, ty) in [
        (
            "exec.read \"id\" as a:\n    output: result.exitCode\n",
            &int,
        ),
        ("@[output]: result.exitCode\nexec.read \"id\" as a\n", &int),
        ("exec.read \"id\" as a, output: result.exitCode\n", &int),
        (
            "exec.read \"id\" as a:\n    output: int? = result.exitCode\n",
            &int,
        ),
    ] {
        let source = format!("{source}\noutput: a.output\n");
        let plan = check_all(&source).unwrap_or_else(|d| panic!("{source}: {d:?}"));
        round_trip(&source, &plan);
        assert_eq!(&plan.scenario.output.as_ref().unwrap().ty, ty, "{source}");
    }
    let typed = "exec.read \"id\" as a:\n    output: int = result.exitCode\n";
    assert_eq!(check_all(typed).unwrap_err()[0].code.to_string(), "RCL2304");
}

#[test]
fn exec_read_reports_the_second_binding_and_preserves_exec_fields() {
    for (source, code, line, col) in [
        ("exec.read \"pwd\":\n    readOnly: true\n", "RCL2204", 2, 5),
        ("exec.read \"pwd\", readOnly: false\n", "RCL2204", 1, 18),
        ("exec.read \"pwd\" as p\noutput: p.ok\n", "RCL2002", 2, 11),
        ("exec.read\n", "RCL2203", 1, 1),
        ("message.read \"a\"\n", "RCL2004", 1, 9),
        ("exec.read.extra \"a\"\n", "RCL2004", 1, 11),
        ("defaults for exec.read: workdir: \"/\"\n", "RCL2004", 1, 19),
    ] {
        let d = &check_all(source).unwrap_err()[0];
        assert_eq!(d.code.to_string(), code, "{source} {d:?}");
        assert_eq!(
            (d.position.line, d.position.column),
            (line, col),
            "{source}"
        );
    }
}

#[test]
fn exec_read_completion_respects_qualified_operations_and_the_contract() {
    let mut available = contracts();
    assert_eq!(
        rcl_check::complete_operation(&available, "exec."),
        ["exec.read"]
    );
    assert_eq!(
        rcl_check::complete_operation(&available, "exec.r"),
        ["exec.read"]
    );
    let mut other = available
        .iter()
        .find_map(|c| c.operation("message"))
        .unwrap()
        .clone();
    other.name = "exec.read".into();
    available[0].operations.push(other);
    assert_eq!(
        rcl_check::complete_operation(&available, "exec."),
        ["exec.read"]
    );
    let parsed = rcl_syntax::parse("main.rcl", b"exec.read \"hello\"\n");
    let plan = rcl_check::check(&parsed, &available, &Profile::all(&available)).unwrap();
    let Step::Operation(op) = &plan.scenario.steps[0] else {
        panic!()
    };
    assert_eq!(op.contract, "core/exec.read");
    assert_eq!(op.args[0].name, "text");
    assert_eq!(op.args.len(), 1);
    for contract in &mut available {
        contract
            .operations
            .retain(|op| !op.name.starts_with("exec"));
    }
    assert!(rcl_check::complete_operation(&available, "exec").is_empty());
}

#[test]
fn path_conditions_guard_optional_result_fields_after_defaults() {
    for invocation in [
        "exec \"x\" as step, creates: \"flag\"",
        "target.exec.read \"x\" as step, removes: \"flag\"",
        "defaults for exec: creates: \"flag\"\nexec \"x\" as step",
        "defaults for exec: removes: \"flag\"\nexec.read \"x\" as step",
        "probe \"x\" as step, removes: \"flag\"",
    ] {
        for field in ["text", "stdout", "stderr", "exitCode"] {
            let source = format!("{invocation}\noutput: step.{field}\n");
            let d = &check_all(&source).unwrap_err()[0];
            assert_eq!(d.code.to_string(), "RCL2303", "{source}");
            assert_eq!(
                (d.position.line as usize, d.position.column),
                (source.lines().count(), 9)
            );
        }
        let source = format!("{invocation}\noutput: step.text if step.succeeded else \"-\"\n");
        round_trip("guarded path", &check_all(&source).unwrap());
        check_all(&format!("{invocation}\noutput: step.text ?? \"-\"\n")).unwrap();
    }
}

#[test]
fn path_conditions_keep_the_result_present_inside_the_success_output() {
    let source = "exec \"x\" as p:\n    creates: \"flag\"\n    output: result.text\n";
    for tail in [
        "output: p.output ?? \"-\"",
        "message p.output, when: p.succeeded",
    ] {
        check_all(&format!("{source}{tail}\n")).unwrap();
    }
    let d = &check_all(&format!("{source}output: p.output\n")).unwrap_err()[0];
    assert_eq!(d.code.to_string(), "RCL2303");
    assert_eq!((d.position.line, d.position.column), (4, 9));
    check_all("defaults for exec: creates: \"flag\"\nprobe \"x\" as probe\noutput: probe.ok\n")
        .unwrap();
}

/// The contract of these operations declares the output, and no contract says
/// that it can be missing. It can after a guard and with allowFail
/// (language.md, section 16.9).
#[test]
fn a_declared_output_can_be_missing_after_a_step_that_may_not_succeed() {
    for invocation in [
        "fs.read \"/x\"",
        "fs.stat \"/x\"",
        "fs.list \"/x\"",
        "fs.bytes \"/x\"",
        "prompt \"x\"",
    ] {
        check_all(&format!("{invocation} as step\noutput: step.output\n")).unwrap();
        for property in ["when: go", "policy.allowFail: true"] {
            let step = format!("param go: bool\n{invocation} as step:\n    {property}\n");
            let source = format!("{step}output: step.output\n");
            let errors = check_all(&source).unwrap_err();
            assert_eq!(errors.len(), 1, "{source}");
            assert_eq!(errors[0].code.to_string(), "RCL2303", "{source}");
            assert_eq!(
                (errors[0].position.line, errors[0].position.column),
                (4, 9),
                "{source}"
            );
            for test in [
                "step.output has value",
                "step.output is missing",
                "step.output ?? null",
            ] {
                check_all(&format!("{step}output: {test}\n")).unwrap();
            }
        }
    }
    // A comparison needs a value too. It was false for a missing one.
    let source = "param go: bool\nfs.stat \"/x\" as step:\n    when: go\nmessage \"new\", when: step.output == null\n";
    assert_eq!(
        check_all(source).unwrap_err()[0].code.to_string(),
        "RCL2303"
    );
}

#[test]
fn path_conditions_reject_empty_and_nul_constant_paths() {
    for (prefix, path) in [
        ("exec \"x\", creates: ", r#""""#),
        ("defaults for exec: removes: ", r#""a\u0000b""#),
    ] {
        let d = &check_all(&format!("{prefix}{path}\n")).unwrap_err()[0];
        assert_eq!(d.code.to_string(), "RCL4005", "{d:?}");
        assert_eq!(d.position.column as usize, prefix.len() + 1);
    }
}

#[test]
fn header_guards_match_guard_properties_for_plans_and_narrowing() {
    for (short, long) in [
        (
            "message note when note has value",
            "message note, when: note has value",
        ),
        (
            "message x when x has value, each: x in [note]",
            "message x, each: x in [note], when: x has value",
        ),
        (
            "exec.read [\"echo\", note] as x when note has value:\n    workdir: \"/\"\noutput: x.text ?? \"-\"",
            "exec.read [\"echo\", note] as x:\n    workdir: \"/\"\n    when: note has value\noutput: x.text ?? \"-\"",
        ),
        (
            "exec as x when enabled, cmd: [\"echo\"]",
            "exec as x, cmd: [\"echo\"], when: enabled",
        ),
    ] {
        let prefix = "param note: string?\nparam enabled: bool\n";
        let a = check_all(&format!("{prefix}{short}\n")).unwrap();
        let b = check_all(&format!("{prefix}{long}\n")).unwrap();
        assert_eq!(without_positions(&a), without_positions(&b));
    }
}

#[test]
fn prefix_properties_give_the_plan_of_the_canonical_form() {
    let prefix = "param enabled: bool\nparam names: list[string]\n";
    for sources in [
        // The prefix properties become the first properties of the block,
        // in their order, and the header guard follows them (S13).
        [
            "@[workdir]: \"/src\"\n@[env.LANG]: \"C\"\nexec \"make\" as build when enabled",
            "exec \"make\" as build:\n    workdir: \"/src\"\n    env:\n        LANG: \"C\"\n    when: enabled",
            "@[workdir]: \"/src\"\nexec \"make\" as build when enabled, env.LANG: \"C\"",
        ],
        [
            "@[output]: string = result.text\nexec.read \"hostname\" as host",
            "exec.read \"hostname\" as host:\n    output: string = result.text",
            "exec \"hostname\" as host:\n    readOnly: true\n    output: string = result.text",
        ],
        [
            "@[each]: name in names\n@[when]: name != \"\"\nexec [\"echo\", name] as replies",
            "exec [\"echo\", name] as replies:\n    each: name in names\n    when: name != \"\"",
            "@[each]: name in names\nexec [\"echo\", name] as replies, when: name != \"\"",
        ],
        // An explicit prefix argument wins over an inherited default.
        [
            "defaults for exec:\n    workdir: \"/a\"\n\n@[workdir]: \"/b\"\nexec \"make\"",
            "defaults for exec:\n    workdir: \"/a\"\n\nexec \"make\", workdir: \"/b\"",
            "defaults for exec:\n    workdir: \"/a\"\n\nexec \"make\":\n    workdir: \"/b\"",
        ],
        // An annotation is no property: it reaches no plan (chapter 40).
        [
            "@nolint(exec-prefer-native): \"Legacy\"\nexec \"make\"",
            "@build: true\nexec \"make\"",
            "exec \"make\"",
        ],
    ] {
        let plans = sources.map(|source| {
            let plan = check_all(&format!("{prefix}{source}\n"))
                .unwrap_or_else(|e| panic!("{source}: {e:?}"));
            without_positions(&plan)
        });
        for (source, plan) in sources.iter().zip(&plans) {
            assert_eq!(plan, &plans[0], "{source}");
        }
    }
}

#[test]
fn documentation_stays_with_a_parameter_across_its_annotations() {
    let source = "## The port.\n@nolint(hardcoded-port): \"Fixed\"\nparam port: int = 80\nparams:\n    ## The host.\n    @build: true\n    host: string = \"web\"\n\noutput: {port: port, host: host}\n";
    let plan = check_all(source).unwrap();
    let docs: Vec<Option<&str>> = plan
        .command_line
        .iter()
        .map(|opt| opt.doc.as_deref())
        .collect();
    assert_eq!(docs, [Some("The port."), Some("The host.")]);
}

#[test]
fn prefix_properties_keep_the_order_of_evaluation_and_their_positions() {
    // `@[env.A]: a` before `exec "x", workdir: w` evaluates a before w.
    let prefix = "param a: string\nparam w: string\n";
    let ordered = check_all(&format!("{prefix}@[env.A]: a\nexec \"x\", workdir: w\n")).unwrap();
    let canonical = check_all(&format!(
        "{prefix}exec \"x\":\n    env.A: a\n    workdir: w\n"
    ))
    .unwrap();
    assert_eq!(without_positions(&ordered), without_positions(&canonical));
    let json = ordered.to_json();
    assert!(json.contains("\"at\": \"main.rcl:3:11\""), "{json}");
    for (source, code, line, column) in [
        ("@[directory]: \"/src\"\nexec \"make\"", "RCL2202", 1, 3),
        ("@[cmd]: [\"make\"]\nexec \"make\"", "RCL2204", 1, 3),
        ("@[readOnly]: true\nexec.read \"pwd\"", "RCL2204", 1, 3),
        (
            "@[env.LANG]: \"C\"\nexec \"make\":\n    env.LANG: \"en\"",
            "RCL2204",
            3,
            9,
        ),
        ("@[workdir]: 1\nexec \"make\"", "RCL2301", 1, 13),
        ("@[when]: 1\nexec \"make\"", "RCL2301", 1, 10),
    ] {
        let errors = check_all(&format!("{source}\n")).expect_err(source);
        let first = &errors[0];
        assert_eq!(
            (
                first.code.to_string(),
                first.position.line,
                first.position.column
            ),
            (code.to_owned(), line, column),
            "{source}"
        );
    }
}

#[test]
fn optional_property_commas_give_the_same_plan() {
    for sources in [
        [
            "exec \"echo\" as x, when: enabled, workdir: \"/\"",
            "exec \"echo\" as x when: enabled workdir: \"/\"",
            "exec \"echo\" as x, when: enabled workdir: \"/\"",
            "exec \"echo\" as x:\n    when: enabled\n    workdir: \"/\"",
        ],
        [
            "message item as m, each: item in [\"a\", \"b\"], output: item",
            "message item as m each: item in [\"a\", \"b\"] output: item",
            "message item as m each: item in [\"a\", \"b\"], output: item",
            "message item as m:\n    each: item in [\"a\", \"b\"]\n    output: item",
        ],
        [
            "exec cmd: [\"true\"], readOnly: true",
            "exec, cmd: [\"true\"] readOnly: true",
            "exec cmd: [\"true\"] readOnly: true",
            "exec:\n    cmd: [\"true\"]\n    readOnly: true",
        ],
    ] {
        let prefix = "param enabled: bool\n";
        let plans = sources.map(|source| {
            let plan = check_all(&format!("{prefix}{source}\n"))
                .unwrap_or_else(|e| panic!("{source}: {e:?}"));
            without_positions(&plan)
        });
        for (source, plan) in sources.iter().zip(&plans) {
            assert_eq!(plan, &plans[0], "{source}");
        }
    }
}

#[test]
fn an_explicit_current_target_resolves_to_the_same_operation() {
    for source in [
        "exec \"uptime\"\n",
        "exec \"echo ok\" as probe, readOnly: true\n\noutput: probe.text\n",
        "message \"ready\"\n",
    ] {
        let short = check_all(source).unwrap();
        let long = check_all(&format!("target.{source}")).unwrap();
        assert_eq!(without_positions(&short), without_positions(&long));
    }
    let errors = check_all("target.unknown \"x\"\n").unwrap_err();
    assert_eq!(errors[0].code.to_string(), "RCL2004");
    assert_eq!(errors[0].position.column, 8);
}

#[test]
fn operation_each_checks_the_guard_first_and_exposes_only_aggregate_fields() {
    let source = r#"param notes: list[string?]
exec ["echo", note] as batch:
    title: "Note $index"
    output: "$index: $(result.text)"
    when: note has value
    each: index, note in notes
output:
    messages: batch.items
    attempts: batch.attempts
    runs: batch.iterations
"#;
    let plan = check_all(source).unwrap();
    round_trip("guarded repeated operation", &plan);
    let Step::Operation(op) = &plan.scenario.steps[0] else {
        panic!()
    };
    let aggregate = &plan.var(op.name.unwrap()).ty;
    assert_ne!(*aggregate, op.result_type);
    let fields = &plan
        .types
        .iter()
        .find(|r| Some(r.name.as_str()) == aggregate.record())
        .unwrap()
        .fields;
    for (name, ty) in [
        ("items", Type::list(Type::String)),
        ("iterations", Type::list(op.result_type.clone())),
    ] {
        let field = fields.iter().find(|f| f.name == name).unwrap();
        assert_eq!(field.ty, ty);
        assert!(!field.optional);
    }
    assert!(
        fields
            .iter()
            .all(|f| f.name != "output" && f.name != "text")
    );
}

#[test]
fn operation_each_binds_map_keys_and_restores_the_surrounding_scope() {
    let source = r#"param labels: map[string]
message key + value, each: key, value in labels
message value, each: value in labels
message item as repeated, each: item in ["ok"]
values:
    item: repeated.status
output: item
"#;
    let plan = check_all(source).unwrap();
    round_trip("map and list iteration", &plan);
}

#[test]
fn the_invocation_can_replace_its_contract_output() {
    for source in [
        "fs.read \"/etc/example\" as data, output: len(result.output)\noutput: data.output ?? -1\n",
        "fs.stat \"/etc/example\" as data, outputs: {missing: result.output is null}\noutput: data.missing\n",
        "fs.list \"/etc\" as data, output: len(result.output)\noutput: data.output ?? -1\n",
        "fs.bytes \"/etc/example\" as data, output: result.output\n",
        "fs.read path as data, each: path in [\"a\", \"b\"]\noutput: data.items\n",
        "fs.stat path as data, each: path in [\"a\", \"b\"]\noutput: [item is null for item in data.items]\n",
        "fs.read path as data, each: path in [\"a\"], outputs: {path: path, text: result.output}\noutput: data.items[0].text\n",
        "exec \"pwd\" as data, output: result.text\noutput: [data.exitCode, len(data.output ?? \"\")]\n",
    ] {
        let plan = check_all(source).unwrap_or_else(|e| panic!("{source}\n{e:?}"));
        round_trip(source, &plan);
    }
    for (source, code) in [
        (
            "fs.stat \"a\" as data, output: {missing: result.output is null}\noutput: data.output.path\n",
            "RCL2002",
        ),
        (
            "fs.read path as data, each: path in [\"a\"]\noutput: data.output\n",
            "RCL2002",
        ),
        (
            "fs.read path as data, each: path in [\"a\"], sensitive: true\nexec [\"echo\", data.items[0]]\n",
            "RCL2401",
        ),
        ("fs.stream path as data, each: path in [\"a\"]\n", "RCL2402"),
    ] {
        let errors = check_all(source).unwrap_err();
        assert_eq!(errors[0].code.to_string(), code, "{source}\n{errors:?}");
    }
}

#[test]
fn operation_each_separates_aggregate_output_types() {
    let source = r#"message item as text, each: item in ["ok"], output: item
message item as number, each: item in ["ok"], output: 1
message item as bare, each: item in ["ok"]
output:
    text: text.items
    number: number.items
    count: bare.attempts
"#;
    let plan = check_all(source).unwrap();
    round_trip("distinct aggregate output types", &plan);
    let names = plan
        .scenario
        .steps
        .iter()
        .map(|step| match step {
            Step::Operation(op) => plan.var(op.name.unwrap()).ty.record().unwrap(),
            _ => panic!(),
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(names.len(), 3);
}

#[test]
fn operation_each_respects_scope_and_collection_types() {
    for (source, code) in [
        ("message x, each: x in 3\n", "RCL2301"),
        ("message x, each: x in x\n", "RCL2009"),
        ("message x, each: x, x in [1]\n", "RCL2006"),
        ("param x: int\nmessage x, each: x in [1]\n", "RCL2007"),
        ("message x, each: x in [\"ok\"]\nmessage x\n", "RCL2009"),
        ("message i, each: i, x in [\"ok\"]\n", "RCL2301"),
        (
            "message x as m, each: x in [\"ok\"]\noutput: m.items\n",
            "RCL2002",
        ),
        (
            "exec [x] as m, each: x in [\"ok\"]\noutput: m.text\n",
            "RCL2002",
        ),
        (
            "exec [x] as m, each: x in [\"ok\"], output: result.text\noutput: m.output\n",
            "RCL2002",
        ),
        (
            "param s: string?\nmessage s, each: x in [1], when: s has value\nmessage s\n",
            "RCL2304",
        ),
    ] {
        let errors = check_all(source).unwrap_err();
        assert_eq!(errors[0].code.to_string(), code, "{source}\n{errors:?}");
    }
}

#[test]
fn operation_each_validates_bindings_source_scope_and_aggregate() {
    let source = r#"param labels: map[string]
message value as batch, each: key, value in labels, output: key
output: batch.items
"#;
    let valid = check_all(source).unwrap();
    round_trip("repeated message", &valid);
    for change in 0..7 {
        let mut p = valid.clone();
        let Step::Operation(op) = &mut p.scenario.steps[0] else {
            panic!()
        };
        let each = op.each.as_mut().unwrap();
        let name = op.name.unwrap();
        match change {
            0 => each.first = Some(each.element),
            1 => p.variables[each.element as usize].ty = Type::Bool,
            2 => p.variables[each.first.unwrap() as usize].ty = Type::Int,
            3 => each.source.kind = ExprKind::Var { var: each.element },
            4 => p.scenario.output = op.output.clone(),
            5 => p.variables[name as usize].ty = op.result_type.clone(),
            _ => {
                let aggregate = p.variables[name as usize].ty.record().unwrap();
                let fields = &mut p
                    .types
                    .iter_mut()
                    .find(|r| r.name == aggregate)
                    .unwrap()
                    .fields;
                fields
                    .iter_mut()
                    .find(|f| f.name == "items")
                    .unwrap()
                    .optional = true;
            }
        }
        assert!(p.validate().is_err(), "accepted invalid iteration {change}");
    }
}

fn operation(plan: &Plan, index: usize) -> &rcl_plan::Operation {
    match &plan.scenario.steps[index] {
        Step::Operation(op) => op,
        step => panic!("step {index} is no operation: {step:?}"),
    }
}

#[test]
fn policy_comprehensions_bind_the_levels_of_the_try_result() {
    use rcl_plan::Level::{Public, Sensitive};
    for (operation, items) in [
        (r#"fs.read "sample""#, "lines(result.output)"),
        (r#"fs.list "files""#, "result.output"),
        (r#"exec.read ["echo", "one"]"#, "lines(result.stdout)"),
    ] {
        for policy in ["changedWhen", "failedWhen", "output"] {
            let key = if policy == "output" {
                policy.to_owned()
            } else {
                format!("policy.{policy}")
            };
            for (sensitive, level) in [(true, Sensitive), (false, Public)] {
                let setting = format!("    sensitive: {sensitive}");
                let test = format!(
                    "    {key}: len([len([inner for inner in [row]]) for row in {items}]) < 0"
                );
                for (first, last) in [(&setting, &test), (&test, &setting)] {
                    let source = format!("{operation} as data:\n{first}\n{last}\n");
                    for result in [check_all(&source), unfolded(&source)] {
                        let plan = result.unwrap_or_else(|e| panic!("{source}: {e:?}"));
                        plan.validate().unwrap_or_else(|e| panic!("{source}: {e}"));
                        for name in ["row", "inner"] {
                            let var = plan.variables.iter().find(|v| v.name == name).unwrap();
                            assert_eq!(var.level, level, "{source}");
                        }
                    }
                }
            }
        }
    }

    // Only the fields covered by the argument or explicit list are sensitive.
    for (prefix, property, levels) in [
        ("", "sensitive: [\"stdout\"]", [Sensitive, Public]),
        (
            "secret token: string\n\n",
            "env:\n        TOKEN: token",
            [Sensitive, Sensitive],
        ),
    ] {
        let source = format!(
            "{prefix}exec [\"tool\"]:\n    policy:\n        changedWhen: len([out for out in lines(result.stdout)]) > 0\n        failedWhen: len([err for err in lines(result.stderr)]) > 0\n    {property}\n"
        );
        let mut plan = check_all(&source).unwrap_or_else(|e| panic!("{source}: {e:?}"));
        plan.validate().unwrap_or_else(|e| panic!("{source}: {e}"));
        for (name, level) in ["out", "err"].into_iter().zip(levels) {
            let var = plan.variables.iter().find(|v| v.name == name).unwrap();
            assert_eq!(var.level, level, "{source}");
        }
        let row = plan.variables.iter_mut().find(|v| v.name == "out").unwrap();
        row.level = Public;
        assert!(plan.validate().is_err(), "{source}");
    }
}

#[test]
fn a_policy_and_an_output_share_protected_fields_without_exposing_them() {
    let source = r#"fs.read "sample" as data:
    policy.failedWhen: len([value for value in lines(result.output)]) == 0
    output: collect
        each: i, row in lines(result.output)
        item: i
    sensitive: true
"#;
    let plan = check_all(source).unwrap_or_else(|e| panic!("{e:?}"));
    plan.validate().unwrap();
    for name in ["value", "i", "row"] {
        let local = plan.variables.iter().find(|v| v.name == name).unwrap();
        assert_eq!(local.level, rcl_plan::Level::Sensitive, "{name}");
    }
    let public = source.replace("        item: i", "        key: row\n        item: i");
    let errors = check_all(&public).unwrap_err();
    assert_eq!(errors[0].code.to_string(), "RCL2401", "{errors:?}");
}

#[test]
fn the_plan_marks_sensitive_fields_and_levels() {
    // Each row: the source, and the sensitive fields of the last step.
    let rows: [(&str, &[&str]); 7] = [
        // `true` names `output` too, which hides the diff of a dry run
        // (operations.md, section 4.5).
        (
            "exec \"x\":\n    sensitive: true\n",
            &["stdout", "stderr", "exitCode", "text", "output"],
        ),
        ("message \"x\":\n    sensitive: true\n", &["output"]),
        (
            "message \"x\":\n    output: 1\n    sensitive: true\n",
            &["output"],
        ),
        ("exec \"x\":\n    sensitive: [\"stdout\"]\n", &["stdout"]),
        (
            "secret token: string\n\nexec \"x\":\n    env:\n        TOKEN: token\n",
            &["stdout", "stderr", "text"],
        ),
        (
            "secret token: string\n\nexec \"x\":\n    env:\n        TOKEN: token\n    sensitive: false\n",
            &[],
        ),
        ("exec \"x\"\n", &[]),
    ];
    for (source, fields) in rows {
        let plan = check_all(source).unwrap_or_else(|e| panic!("{source}: {e:?}"));
        let op = operation(&plan, plan.scenario.steps.len() - 1);
        assert_eq!(op.sensitive, fields, "{source}");
        plan.validate().unwrap_or_else(|e| panic!("{source}: {e}"));
    }
}

/// The help of a program names the secrets with their documentation
/// comments (secrets.md, section 7).
#[test]
fn the_plan_holds_the_documentation_of_a_secret() {
    let source = "## The token of the registry.\n## It can only read.\nsecret token: string\nsecret plain: bytes\n\n## The key of the host.\n@build(os): \"linux\"\nsecret key: bytes\n\nmessage \"x\"\n";
    let plan = check_all(source).unwrap();
    round_trip(source, &plan);
    let docs: Vec<_> = plan
        .scenario
        .secrets
        .iter()
        .map(|s| s.doc.as_deref())
        .collect();
    assert_eq!(
        docs,
        [
            Some("The token of the registry.\nIt can only read."),
            None,
            Some("The key of the host."),
        ]
    );
}

#[test]
fn the_plan_holds_secrets_without_values() {
    let source = "secret token: string\n\nexec \"x\":\n    env:\n        TOKEN: token\n\nexec [\"tool\", expose(token)]\n";
    let plan = check_all(source).unwrap();
    let [secret] = &plan.scenario.secrets[..] else {
        panic!("one secret: {:?}", plan.scenario.secrets);
    };
    let var = &plan.variables[secret.var as usize];
    assert_eq!((var.kind, &var.ty), (VarKind::Secret, &Type::String));
    assert_eq!(var.level, rcl_plan::Level::Sensitive);
    let env = &operation(&plan, 0)
        .args
        .iter()
        .find(|a| a.name == "env")
        .unwrap()
        .value;
    assert_eq!(env.level, rcl_plan::Level::Sensitive, "{env:?}");
    let cmd = &operation(&plan, 1).args[0].value;
    assert_eq!(cmd.level, rcl_plan::Level::Marked);
    let ExprKind::List { items } = &cmd.kind else {
        panic!("a list: {cmd:?}");
    };
    assert_eq!(items[0].level, rcl_plan::Level::Public);
    assert_eq!(items[1].level, rcl_plan::Level::Marked);
    plan.validate().unwrap();
    let json = plan.to_json();
    assert!(json.contains("\"level\": \"marked\""), "{json}");
    assert_eq!(rcl_plan::Plan::from_json(&json).unwrap(), plan);
}

#[test]
fn values_that_stay_public() {
    for source in [
        // expose keeps a nullable type, and a public value stays public.
        "param x: string? = null\n\noutput: expose(x)\n",
        // sensitive: true covers no output that the result does not have.
        "message \"x\" as m:\n    sensitive: true\n\noutput: m\n",
    ] {
        check_all(source).unwrap_or_else(|e| panic!("{source}: {e:?}"));
    }
}

#[test]
fn a_secret_is_visible_everywhere_but_in_the_default_of_a_parameter() {
    let source = "secret token: string\nparam name = token\n";
    let errors = check_all(source).unwrap_err();
    assert_eq!(errors[0].code.to_string(), "RCL2009");
    // `defaults` reads the names that are visible where it stands: not a
    // value of the scenario, which follows it.
    let source = "defaults for exec:\n    workdir: later\n\nvalues:\n    later: \"x\"\n";
    let errors = check_all(source).unwrap_err();
    assert_eq!(errors[0].code.to_string(), "RCL2009");
    let env = "env: \"TOKEN\": token";
    let short = format!("secret token: string\n\ndefaults for exec:\n    {env}\n\nexec [\"x\"]\n");
    let full = format!("secret token: string\n\nexec [\"x\"]:\n    {env}\n");
    assert_eq!(
        without_positions(&check_all(&short).unwrap()),
        without_positions(&check_all(&full).unwrap())
    );
}

#[test]
fn record_literals_and_shorthand_match_explicit_fields() {
    let source = "param name = \"web\"\nparam port = 80\n";
    for (short, full) in [
        (
            "output: {name, port}\n",
            "output: {name: name, port: port}\n",
        ),
        (
            "output:\n    name\n    port\n",
            "output:\n    name: name\n    port: port\n",
        ),
        (
            // Keep the nested layout at the same source offset. Its
            // generated name contains that offset in both plans.
            "output: {name,       endpoint: {port}}\n",
            "output: {name: name, endpoint: {port: port}}\n",
        ),
        (
            "output: list[any] = [{port, name}]\n",
            "output: list[any] = [{port: port, name: name}]\n",
        ),
        (
            "output: {name, port}.name\n",
            "output: {name: name, port: port}.name\n",
        ),
    ] {
        let p = check_all(&format!("{source}{short}")).unwrap();
        let q = check_all(&format!("{source}{full}")).unwrap();
        round_trip(short, &p);
        assert_eq!(without_positions(&p), without_positions(&q), "{short}");
    }
}

#[test]
fn record_literals_keep_computed_maps_and_scalar_values_distinct() {
    for s in [
        "param key = \"id\"\noutput: map[int] = key: 1\n",
        "param key = \"id\"\noutput: map[int] =\n    \"$(key)!\": 1\n",
        "param name = \"abc\"\noutput: {name, n: {name}.name}\n",
        "param name = \"abc\"\noutput: [{name}, {name: \"other\"}]\n",
        "param name = \"abc\"\noutput: [name]\n",
        "param name = \"abc\"\noutput: [ {name, i} for i in [1,2]]\n",
        "param name = \"abc\"\noutput: \"$( {name}.name )\"\n",
        "type Host:\n    name: string\n    tag?: int\nparam name = \"abc\"\noutput: Host = {name}\n",
        "type Host:\n    name: string\nparam name = \"abc\"\noutput: Host:\n    name\n",
        "param name = \"abc\"\noutput: {label: args.name, name}\n",
        "values:\n    s: {name}\n    name: \"abc\"\noutput: s.name\n",
    ] {
        let p = check_all(s).unwrap_or_else(|e| panic!("{s} {e:?}"));
        round_trip(s, &p);
    }
    for (s, code) in [
        (
            "param key = \"key\"\noutput: map[string] = {key}\n",
            "RCL2301",
        ),
        (
            "param key = \"key\"\noutput: map[string] =\n    key\n",
            "RCL2301",
        ),
        ("output: {unknown}\n", "RCL2001"),
        ("output: {x: 1, x: 2}\n", "RCL2204"),
        (
            "param name = \"abc\"\noutput: {name, \"name\": name}\n",
            "RCL2204",
        ),
        ("param name = \"abc\"\noutput: {(name): name}\n", "RCL1101"),
        ("type Host:\n    port: int\noutput: Host = {}\n", "RCL2203"),
    ] {
        let errors = check_all(s).unwrap_err();
        assert_eq!(errors[0].code.to_string(), code, "{s} {errors:?}");
    }
}

#[test]
fn comprehensions_and_collect_produce_the_same_lazy_plan() {
    for (input, expression, each, filter, item) in [
        (
            "param xs: list[int]\n",
            "[n * 2 for n in xs]",
            "n in xs",
            "",
            "n * 2",
        ),
        (
            "param xs: list[string?]\n",
            "[upper(s) for s in xs when s has value]",
            "s in xs",
            "s has value",
            "upper(s)",
        ),
        (
            "param xs: list[string]\n",
            "[parse[int](s) for s in xs when s != \"bad\"]",
            "s in xs",
            "s != \"bad\"",
            "parse[int](s)",
        ),
        (
            "param xs: map[int]\n",
            "[v for v in xs when v > 1]",
            "v in xs",
            "v > 1",
            "v",
        ),
    ] {
        let when = if filter.is_empty() {
            String::new()
        } else {
            format!("    when: {filter}\n")
        };
        let block = format!("{input}output: collect\n    each: {each}\n{when}    item: {item}\n");
        let short = format!("{input}output: {expression}\n");
        let expected = check_all(&block).unwrap();
        let actual = check_all(&short).unwrap();
        assert_eq!(
            without_positions(&actual),
            without_positions(&expected),
            "{expression}"
        );
        round_trip(expression, &actual);
    }
}

#[test]
fn comprehensions_scope_source_and_projection_independently() {
    for s in [
        "param names = [upper(s) for s in hosts]\nparam hosts = [\"web\"]\noutput: names\n",
        "param hosts = [\"web\"]\noutput: join([upper(s) for s in hosts], \",\")\n",
        "param rows: list[list[int]]\noutput: [[n * 2 for n in row] for row in rows]\n",
        "param list = [1]\nparam ready = true\noutput: [n for n in list when ready]\n",
        "param xs: list[int]\noutput: [n for n in xs][0] ?? 0\n",
        "output: list[list[int]] = [[] for n in [1, 2]]\n",
        "param rows: list[int?]\noutput: [n + 1 for n in rows when n has value]\n",
        "param items: list[string]\nvalues:\n    names: [prefix + s for s in items]\n    prefix: \"dev-\"\noutput: names\n",
    ] {
        let p = check_all(s).unwrap_or_else(|e| panic!("{s} {e:?}"));
        round_trip(s, &p);
    }
    for (source, code) in [
        ("output: [s for s in 1]\n", "RCL2301"),
        ("output: [s for s in []]\n", "RCL2307"),
        ("output: [s for s in s]\n", "RCL2001"),
        ("output: [s for s in [1] when s]\n", "RCL2301"),
        ("output: [[n for n in [0]] for n in [1]]\n", "RCL2007"),
        (
            "param xs: list[int?]\noutput: [x + 1 for x in xs]\n",
            "RCL2304",
        ),
        ("values: xs: [s for s in [1]]\noutput: s\n", "RCL2001"),
    ] {
        let d = check_all(source).unwrap_err();
        assert_eq!(d[0].code.to_string(), code, "{source} {d:?}");
    }
}

#[test]
fn inferred_parameter_plans_match_written_types_and_keep_lazy_dependencies() {
    for source in [
        r#"## Listen here.
param next: int = params["po" + "rt"] + 1
param path: string = "/opt/$app"
param app: string = lower("WEB")
param port: int = parse[int](raw)
param raw: string = "invalid"
output: [args.port ?? 0, params.port, next]
"#,
        r#"params:
    primary hosts: list[string] = ["web", "db"]
    primary: bool = true
    embed: int = 2
param name: string = args.alias ?? "web"
param alias: string = "db"
output: params
"#,
        r#"template path:
    param version: int = n + 1
    param n: int = 1
    param prefix: string = render(dir, mode: 0)
    text: "$prefix/$version"
template dir:
    param mode: int = 0
    text: "v$mode"
output: render(path, n: 9)
"#,
    ] {
        let written = check_all(source).unwrap();
        let short = [": string =", ": int =", ": bool =", ": list[string] ="]
            .iter()
            .fold(source.to_owned(), |s, annotation| {
                s.replace(annotation, " =")
            });
        let inferred = check_all(&short).unwrap();
        round_trip("inferred parameters", &inferred);
        assert_eq!(without_positions(&inferred), without_positions(&written));
    }
}

#[test]
fn inferred_parameter_probes_preserve_generic_diagnostics() {
    let source = r#"type Bad[T]:
    a: T = 1
    b: T = 2
param name = args[json.decode[Bad[bool]]("{}").a]
"#;
    let errors = check_all(source).unwrap_err();
    let lines: Vec<_> = errors
        .iter()
        .filter(|d| d.code == rcl_diag::Code::TypeMismatch && d.position.line < 4)
        .map(|d| d.position.line)
        .collect();
    assert_eq!(lines, [2, 3], "{errors:?}");
}

#[test]
fn inferred_template_common_layout_is_available_in_the_body() {
    let source = r#"type Local:
    host: string
    port?: int
type Remote:
    host?: string
    port: int
template t:
    param local: Local
    param remote: Remote
    param servers = [local, remote]
    text: servers[0].host ?? "-"
output: "ok"
"#;
    let plan = check_all(source).unwrap();
    round_trip("inferred template common layout", &plan);
}

#[test]
fn inferred_template_default_uses_its_signature_type() {
    let source = r#"type Local:
    host: string
    port?: int
type Remote:
    host?: string
    port: int
template t:
    param local: Local
    param remote: Remote
    param servers = [local, remote]
    text: ""
output: "ok"
"#;
    let plan = check_all(source).unwrap();
    round_trip("inferred template default type", &plan);
}

#[test]
fn inferred_parameter_signatures_preserve_generic_field_origins() {
    let source = r#"type Box[T]:
    value: T
template first:
    param box = json.decode[Box[int]]("{\"value\":1}")
    text: "$(box.value)"
values:
    patch: partial[Box[int]]:
        value: 2
output: patch.value ?? 0
"#;
    let plan = check_all(source).unwrap();
    round_trip("partial after template input inference", &plan);
    assert!(plan.record("partial[Box(int)]").unwrap().fields[0].optional);
}

#[test]
fn inferred_parameter_types_resolve_before_binding_arguments() {
    for source in [
        "param a = args.b ?? 2\nparam b: int = a\noutput: args\n",
        "param a: int = args.b ?? 2\nparam b = a\noutput: b\n",
        "param a = (args)[\"b\"] ?? 2\nparam b = 3\noutput: args\n",
        "param a = args.b ?? 2\nparam b = params.c\nparam c = 1\noutput: args\n",
        "param proxy: string? = null\nparam alias = proxy\noutput: string? = alias\n",
        "param hosts = [null, \"db\"]\noutput: list[string?] = hosts\n",
        "param ports = [[], [80]]\noutput: list[list[int]] = ports\n",
    ] {
        let p = check_all(source).unwrap();
        round_trip(source, &p);
    }
    let mut source = String::new();
    for i in 0..1024 {
        source.push_str(&format!("param p{i} = p{}\n", i + 1));
    }
    source.push_str("param p1024 = 1\noutput: p0\n");
    let p = check_all(&source).unwrap();
    assert_eq!(p.var(0).ty, Type::Int);
}

#[test]
fn inferred_parameters_diagnose_unknown_types_and_real_default_cycles() {
    for (source, code, line, column) in [
        (
            "template t:\n    param x = render(u, \"bad\")\n    text: \"$x\"\ntemplate u:\n    param n = 1\n    text: \"$n\"\n",
            "RCL2301",
            2,
            25,
        ),
        ("param x = null\n", "RCL2307", 1, 11),
        ("param x = []\n", "RCL2307", 1, 11),
        ("param x = {}\n", "RCL2307", 1, 11),
        ("param x = len([])\n", "RCL2307", 1, 15),
        ("param x = [null]\n", "RCL2307", 1, 12),
        ("param x = args.x ?? 1\n", "RCL2307", 1, 7),
        ("param x = args.y ?? 1\nparam y = x\n", "RCL2307", 1, 7),
        ("param x = x\n", "RCL2008", 1, 7),
        ("param x = params\n", "RCL2008", 1, 7),
        ("param a = (params)[\"b\"]\nparam b = a\n", "RCL2008", 1, 7),
        ("param x = y\nparam y: int = x\n", "RCL2008", 1, 7),
        (
            "template t:\n    param x = y\n    param y = x\n    text: \"\"\n",
            "RCL2008",
            2,
            11,
        ),
        ("param x = y\nvalues: y: 1\n", "RCL2009", 1, 11),
        ("param x = 1\noutput: string = x\n", "RCL2301", 2, 18),
    ] {
        let errors = check_all(source).unwrap_err();
        let d = &errors[0];
        assert_eq!(d.code.to_string(), code, "{source} {errors:?}");
        assert_eq!(
            (d.position.line, d.position.column),
            (line, column),
            "{source} {errors:?}"
        );
        if code == "RCL2307" {
            assert!(d.message.contains("annotation"), "{source} {errors:?}");
        }
    }
}

#[test]
fn parameters_keep_source_order_and_name_what_their_defaults_read() {
    let source = r#"## The directory of the app.
param path: string = "$root/$(params.app)"
param count: int = (params).n + 1
param input: int = args.n ?? 0
param app: string = args.app ?? "worker"
param root: string = "/srv"
param n: int = 2
output: params
"#;
    let p = check_all(source).unwrap();
    round_trip("forward parameter defaults", &p);
    let params: Vec<_> = p
        .scenario
        .params
        .iter()
        .map(|param| p.var(param.var).name.as_str())
        .collect();
    assert_eq!(params, ["path", "count", "input", "app", "root", "n"]);
    let reads: Vec<_> = p
        .scenario
        .params
        .iter()
        .map(|param| param.reads.clone())
        .collect();
    assert_eq!(reads, [vec![3, 4], vec![5], vec![], vec![], vec![], vec![]]);
    let options: Vec<_> = p
        .command_line
        .iter()
        .map(|option| option.option.as_str())
        .collect();
    assert_eq!(options, ["path", "count", "input", "app", "root", "n"]);
    assert_eq!(
        p.command_line[0].default_text.as_deref(),
        Some("\"$root/$(params.app)\"")
    );
    assert_eq!(
        p.command_line[0].doc.as_deref(),
        Some("The directory of the app.")
    );
    let record = p.record("params").unwrap();
    assert_eq!(
        record
            .fields
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>(),
        options
    );
}

#[test]
fn parameter_defaults_detect_cycles_independently_of_the_supplied_inputs() {
    for (source, code, line, column) in [
        ("param a: int = a\n", "RCL2008", 1, 7),
        ("param a: int = (params).a\n", "RCL2008", 1, 7),
        (
            "param x: int = params.y\nparam y: int = z\nparam z: int = params.y\n",
            "RCL2008",
            2,
            7,
        ),
        ("param x: int = args.x ?? x\n", "RCL2008", 1, 7),
        ("param x: int = y\nvalues: y: 1\n", "RCL2009", 1, 16),
        ("param x: int = params.unknown\n", "RCL2002", 1, 23),
        ("param x: int = args.x\n", "RCL2303", 1, 16),
        (
            "param x: int = params.y\nparam y: string\n",
            "RCL2301",
            1,
            16,
        ),
    ] {
        let errors = check_all(source).unwrap_err();
        let d = &errors[0];
        assert_eq!(d.code.to_string(), code, "{source} {d:?}");
        assert_eq!(
            (d.position.line, d.position.column),
            (line, column),
            "{source} {d:?}"
        );
    }
}

#[test]
fn parameter_defaults_can_read_arguments_that_would_make_an_apparent_cycle() {
    let p = check_all("param a: int = args.b ?? 2\nparam b: int = a\noutput: args\n").unwrap();
    round_trip("one supplied argument", &p);
    let p = check_all("param a: bool = args is present\noutput: a\n").unwrap();
    round_trip("supplied arguments as a record", &p);
}

/// The plan holds the value of every argument of a step, so that a backend
/// needs no contract.
#[test]
fn an_argument_that_is_not_bound_has_the_default_of_its_contract() {
    let rows = [
        (
            "exec \"id\"\n",
            "exec \"id\", okCodes: [0], readOnly: false\n",
        ),
        (
            "exec \"id\", readOnly: true\n",
            "exec \"id\", readOnly: true, okCodes: [0]\n",
        ),
        (
            "file \"/etc/app.key\", mode: 0o640\n",
            "file \"/etc/app.key\", mode: 0o640, state: \"present\"\n",
        ),
        (
            "fs.bytes \"/etc/app.key\"\n",
            "fs.bytes \"/etc/app.key\", limit: 1048576\n",
        ),
        (
            "http.get \"https://example.com\"\n",
            "http.get \"https://example.com\", maxBody: 1048576, redirects: 10, connectTimeout: 30s\n",
        ),
        (
            "param codes: list[int] = [0]\nexec \"id\", okCodes: args.codes\n",
            "param codes: list[int] = [0]\nexec \"id\", okCodes: default(args.codes, [0]), readOnly: false\n",
        ),
        (
            "defaults for exec: okCodes: [0, 1]\nexec \"id\"\n",
            "exec \"id\", okCodes: [0, 1], readOnly: false\n",
        ),
    ];
    for (short, full) in rows {
        let plan = check_all(short).unwrap_or_else(|d| panic!("{short}: {d:?}"));
        round_trip(short, &plan);
        assert_eq!(
            without_positions(&plan),
            without_positions(&check_all(full).unwrap()),
            "{short}"
        );
    }

    let plan = check_all("exec \"id\"\nexec \"id\"\n").unwrap();
    let Step::Operation(op) = &plan.scenario.steps[1] else {
        panic!("an operation")
    };
    assert_eq!((op.args[1].at.line, op.args[1].at.column), (2, 1));
}

/// Every policy of `defaults` is an entry of its own: that of the step wins,
/// then the inner scope, and in one scope `defaults for` (language.md,
/// section 39.5).
#[test]
fn defaults_give_policies_entry_by_entry() {
    let group = |head: &str, steps: &str| format!("group \"g\":\n{head}    steps:\n{steps}");
    // Each row: the source with defaults, and the same steps without them.
    let rows = [
        (
            "defaults: policy.timeout: 30m\n\nexec [\"a\"]\nmessage \"b\"\n".to_owned(),
            "exec [\"a\"], policy.timeout: 30m\nmessage \"b\", policy.timeout: 30m\n".to_owned(),
        ),
        (
            "defaults:\n    policy:\n        attempts: 2\n        delay: 1s\n\ndefaults for exec:\n    policy.attempts: 3\n\nexec [\"a\"], policy.delay: 5s\nmessage \"b\"\n".to_owned(),
            "exec [\"a\"]:\n    policy:\n        delay: 5s\n        attempts: 3\nmessage \"b\":\n    policy:\n        attempts: 2\n        delay: 1s\n".to_owned(),
        ),
        // The inner scope wins, also without `for`.
        (
            format!(
                "defaults for exec:\n    policy.attempts: 3\n    policy.delay: 1s\n\n{}exec [\"b\"]\n",
                group("    defaults: policy.attempts: 5\n", "        exec [\"a\"]\n")
            ),
            format!(
                "{}exec [\"b\"]:\n    policy:\n        attempts: 3\n        delay: 1s\n",
                group("", "        exec [\"a\"]:\n            policy:\n                delay: 1s\n                attempts: 5\n")
            ),
        ),
        // They reach the steps of hooks and cases, and no group.
        (
            format!(
                "defaults: policy.timeout: 1m\n\nmatch 1:\n    1:\n        {}",
                "exec [\"a\"]:\n            on failure:\n                message \"b\"\n"
            ),
            "match 1:\n    1:\n        exec [\"a\"]:\n            policy.timeout: 1m\n            on failure:\n                message \"b\", policy.timeout: 1m\n".to_owned(),
        ),
        (
            format!("defaults: policy.timeout: 1m\n\n{}", group("", "        message \"a\"\n")),
            group("", "        message \"a\", policy.timeout: 1m\n"),
        ),
        // The policy counts for the result of the step.
        (
            "defaults: policy.allowFail: true\n\nexec [\"a\"] as a\nmessage a.stdout ?? \"none\"\n".to_owned(),
            "exec [\"a\"] as a, policy.allowFail: true\nmessage a.stdout ?? \"none\", policy.allowFail: true\n".to_owned(),
        ),
    ];
    for (short, full) in rows {
        let plan = check_all(&short).unwrap_or_else(|d| panic!("{short}: {d:?}"));
        round_trip(&short, &plan);
        let full = check_all(&full).unwrap_or_else(|d| panic!("{full}: {d:?}"));
        assert_eq!(
            without_positions(&plan),
            without_positions(&full),
            "{short}"
        );
    }
    // Each row: the source, and the code and the place of its only error.
    for (source, code, at) in [
        ("defaults: policy.nope: 1\n", "RCL2202", (1, 18)),
        ("defaults: policy.attempts: 0\n", "RCL4005", (1, 28)),
        ("defaults: policy.timeout: 1\n", "RCL2301", (1, 27)),
        (
            "defaults: policy.timeout: 1m\n\ndefaults: policy.timeout: 1m\n",
            "RCL2204",
            (3, 18),
        ),
        (
            "defaults for exec: policy.failedWhen: result.failed\n",
            "RCL2009",
            (1, 39),
        ),
        (
            "defaults: policy.allowFail: true\n\nexec [\"a\"] as a\nmessage a.stdout\n",
            "RCL2303",
            (4, 9),
        ),
    ] {
        let errors = check_all(source).unwrap_err();
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        assert_eq!(errors[0].code.to_string(), code, "{source}");
        assert_eq!(
            (errors[0].position.line, errors[0].position.column),
            at,
            "{source}"
        );
    }
}

/// The record `run` is predeclared (language.md, sections 6.4 and 28.8).
#[test]
fn the_record_run_belongs_to_every_scenario() {
    let source = "defaults for exec:\n    env: \"RUN\": run.id\n\nexec [\"a\"]\n\noutput: {id: run[\"id\"], at: run.started + 1h, preview: not run.dryRun, all: run}\n";
    let plan = check_all(source).unwrap();
    round_trip("the record run", &plan);
    assert_eq!(plan.variables.iter().filter(|v| v.name == "run").count(), 1);
    for (source, code, at) in [
        ("param run: string\n", "RCL2006", (1, 7)),
        ("secret run: string\n", "RCL2006", (1, 8)),
        ("values:\n    run: 1\n", "RCL2006", (2, 5)),
        ("exec [\"a\"] as run\n", "RCL2006", (1, 15)),
        ("output: [run for run in [1]]\n", "RCL2007", (1, 18)),
        ("message run.name\n", "RCL2002", (1, 13)),
        ("param a: string = run.id\n", "RCL2009", (1, 19)),
        ("param a: bool = run.dryRun\n", "RCL2009", (1, 17)),
        ("output: run.dryrun\n", "RCL2002", (1, 13)),
        ("template t:\n    text: run.id\n", "RCL2009", (2, 11)),
        ("type T:\n    a: string = run.id\n", "RCL2208", (2, 17)),
    ] {
        let errors = check_all(source).unwrap_err();
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        assert_eq!(errors[0].code.to_string(), code, "{source}");
        assert_eq!(
            (errors[0].position.line, errors[0].position.column),
            at,
            "{source}"
        );
    }
}

#[test]
fn defaults_match_explicit_arguments_and_replace_the_whole_map() {
    let short = r#"param dir: string
defaults for exec:
    workdir: dir
    env: "LANG": "C"
exec "make"
exec "make":
    env: "HOME": "/opt"
"#;
    let explicit = r#"param dir: string
exec "make":
    workdir: dir
    env: "LANG": "C"
exec "make":
    env: "HOME": "/opt"
    workdir: dir
"#;
    let plan = check_all(short).unwrap();
    round_trip("defaults", &plan);
    assert_eq!(
        without_positions(&plan),
        without_positions(&check_all(explicit).unwrap())
    );
    for (source, code) in [
        (
            "defaults for exec: workdir: later\nvalues: later: \".\"\nexec \"make\"\n",
            "RCL2009",
        ),
        (
            "defaults for exec: workdir: 1\nexec \"make\", workdir: \".\"\n",
            "RCL2301",
        ),
        (
            "defaults for exec: readOnly: true, readOnly: false\n",
            "RCL2204",
        ),
    ] {
        let errors = check_all(source).unwrap_err();
        assert_eq!(errors[0].code.to_string(), code, "{source}");
    }
}

#[test]
fn defaults_through_args_stand_in_args_of_the_invocation_after_its_own() {
    // language.md, section 39.5: an entry of args joins args of the
    // invocation after its own arguments, in the order of the entries, and
    // an argument given by its name or through args takes no default.
    let report = Contract::parse(
        r#"contract: 1
name: case
commands:
  report:
    changed: false
    arguments:
      title:
        type: string
      format:
        type: string
"#,
    )
    .unwrap();
    let mut cs = contracts();
    cs.push(report);
    let check = |source: &str| {
        let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
        rcl_check::check(&parsed, &cs, &Profile::all(&cs))
            .unwrap_or_else(|e| panic!("{source}: {e:?}"))
    };
    for (short, explicit) in [
        (
            "param dir: string\ndefaults for exec:\n    args:\n        workdir: dir\n    env: \"LANG\": \"C\"\nexec \"make\"\nexec \"make install\", workdir: \"/srv\"\nexec \"make test\", args.readOnly: false\n",
            "param dir: string\nexec \"make\":\n    args.workdir: dir\n    env: \"LANG\": \"C\"\nexec \"make install\":\n    workdir: \"/srv\"\n    env: \"LANG\": \"C\"\nexec \"make test\":\n    args:\n        readOnly: false\n        workdir: dir\n    env: \"LANG\": \"C\"\n",
        ),
        (
            "defaults for report: args.title: \"Weekly\", format: \"text\"\nreport\nreport args.title: \"Monthly\"\n",
            "report:\n    args.title: \"Weekly\"\n    format: \"text\"\nreport:\n    args.title: \"Monthly\"\n    format: \"text\"\n",
        ),
    ] {
        let plan = check(short);
        round_trip(short, &plan);
        assert_eq!(
            without_positions(&plan),
            without_positions(&check(explicit)),
            "{short}"
        );
    }
}

#[test]
fn dotted_maps_read_both_names_and_record_keys_remain_static() {
    let source = r#"values:
    groups: map[map[int]]:
        group.role: 3
    group: "frontend"
    role: "owner"
    config:
        config.role: group
output: config.config.role
"#;
    round_trip("dotted", &check_all(source).unwrap());
    for (source, code, at) in [
        (
            "output:\n    server.web.port: 80\n    server.web.port: 443\n",
            "RCL2204",
            (3, 16),
        ),
        (
            "output:\n    \"server\": 1\n    server.port: 443\n",
            "RCL2204",
            (3, 5),
        ),
        (
            "param key: string\noutput: map[map[int]]:\n    key.inner: 1\n    key.inner: 2\n",
            "RCL2204",
            (4, 9),
        ),
    ] {
        let errors = check_all(source).unwrap_err();
        assert_eq!(errors[0].code.to_string(), code, "{source}");
        assert_eq!(
            (errors[0].position.line, errors[0].position.column),
            at,
            "{source}"
        );
    }
}

/// A dry run judges each entry of `outputs` on its own, and `output` as a
/// whole (dry-run.md, section 3.3).
#[test]
fn only_the_record_of_outputs_is_judged_entry_by_entry() {
    let source = r#"type Pair:
    a: int
    b: string

param family: string

exec "make" as build:
    outputs:
        code: result.exitCode
        name: "app"

group "g" as g:
    steps:
        exec "x" as x
    outputs:
        x: x.exitCode

match family as m:
    "a":
        exec "y" as y
        outputs:
            n: 1
            y: y.text
    else:
        outputs:
            y: "z"
            n: 2

exec "z" as z:
    output: Pair {a: result.exitCode ?? 0, b: "b"}

outputs:
    code: build.output.code
    pair: Pair {a: 1, b: family}
"#;
    let plan = check_all(source).unwrap();
    round_trip("outputs", &plan);
    let apart = |value: &Option<rcl_plan::Expr>| match &value.as_ref().unwrap().kind {
        ExprKind::Record { apart, .. } => *apart,
        kind => panic!("no record: {kind:?}"),
    };
    let steps = &plan.scenario.steps;
    let output = |i: usize| match &steps[i] {
        Step::Operation(op) => &op.output,
        Step::Group(group) => &group.steps.output,
        step => panic!("{step:?}"),
    };
    assert!(apart(output(0)));
    assert!(apart(output(1)));
    let Step::Match(step) = &steps[2] else {
        panic!("no match step");
    };
    assert!(apart(&step.cases[0].steps.output));
    assert!(apart(&step.fallback.as_ref().unwrap().output));
    assert!(!apart(output(3)));
    assert!(apart(&plan.scenario.output));
    let ExprKind::Record { fields, .. } = &plan.scenario.output.as_ref().unwrap().kind else {
        panic!("no record");
    };
    assert!(matches!(
        fields[1].kind,
        ExprKind::Record { apart: false, .. }
    ));
}

#[test]
fn block_list_uses_common_record_order_and_validates_field_indices() {
    let source =
        "output:\n    - name: \"web\"\n      port: 80\n    - port: 443\n      name: \"db\"\n";
    let plan = check_all(source).unwrap();
    round_trip("list of records", &plan);
    for indices in [vec![0], vec![1, 1], vec![1, 2], vec![], vec![0, 1]] {
        let mut bad = plan.clone();
        let ExprKind::List { items } = &mut bad.scenario.output.as_mut().unwrap().kind else {
            panic!("list")
        };
        assert_eq!(items[0].ty, items[1].ty);
        let ExprKind::Record { field_indices, .. } = &mut items[1].kind else {
            panic!("record")
        };
        assert_eq!(field_indices, &[1, 0]);
        *field_indices = indices.clone();
        assert!(bad.validate().is_err(), "{indices:?}");
    }
    let maps = r#"values:
    store: map[list[map[int]]]:
        "ports":
            - key: 1
              "static": 2
            - "other": 3
    key: "web"
output: store
"#;
    round_trip("map with list of maps", &check_all(maps).unwrap());
    let source = "output:\n    - name: 42\n    - name: \"db\"\n";
    let errors = check_all(source).unwrap_err();
    assert_eq!(errors[0].code.to_string(), "RCL2301");
    assert_eq!((errors[0].position.line, errors[0].position.column), (3, 7));
}

#[test]
fn typed_map_keys_read_later_bindings_and_preserve_local_iteration_names() {
    for source in [
        r#"param env: string
values:
    ports: map[map[int]]:
        "$alias":
            "$prefix": 80
            "https-$env": 443
            "$(service.name)": admin
    alias: "web"
    prefix: "http"
    service: name: "admin"
    admin: 8443
output: ports
"#,
        r#"values:
    lists: map[list[map[int]]]:
        "top": collect
            each: entry in ["one", "two"]
            item:
                "$entry": 1
                "item_$suffix": 2
    suffix: "count"
output: lists
"#,
    ] {
        let plan = check_all(source).unwrap();
        round_trip("typed map", &plan);
    }
}

#[test]
fn bare_map_keys_are_literals_at_each_expected_map_level() {
    let source = r#"param key: int
output: map[map[int]] =
    key:
        nested: 1
"#;
    let plan = check_all(source).unwrap();
    round_trip("literal nested map keys", &plan);
    let output = plan.scenario.output.as_ref().unwrap();
    let ExprKind::Map { entries } = &output.kind else {
        panic!("outer map")
    };
    assert!(matches!(&entries[0].key.kind, ExprKind::String { value } if value == "key"));
    let ExprKind::Map { entries } = &entries[0].value.kind else {
        panic!("inner map")
    };
    assert!(matches!(&entries[0].key.kind, ExprKind::String { value } if value == "nested"));
    let duplicate = "output: map[int] =\n    key: 1\n    \"key\": 2\n";
    let errors = check_all(duplicate).unwrap_err();
    assert_eq!(errors[0].code.to_string(), "RCL2204");
    assert_eq!((errors[0].position.line, errors[0].position.column), (3, 5));
}

#[test]
fn typed_map_reports_bad_types_duplicate_keys_and_cycles() {
    for (source, code, at) in [
        ("output: int:\n    a: 2\n", "RCL2301", (1, 9)),
        ("output: list[int]:\n    a: 2\n", "RCL2301", (1, 9)),
        (
            "output: map[int]:\n    \"a\": 1\n    'a': 2\n",
            "RCL2204",
            (3, 5),
        ),
        (
            "values:\n    a: map[int]:\n        \"x_$a\": 1\n",
            "RCL2008",
            (2, 5),
        ),
        ("output: map[string]:\n    (1): \"x\"\n", "RCL1101", (2, 5)),
    ] {
        let errors = check_all(source).unwrap_err();
        assert_eq!(errors[0].code.to_string(), code, "{source}");
        assert_eq!(
            (errors[0].position.line, errors[0].position.column),
            at,
            "{source}"
        );
    }
}

#[test]
fn field_block_dependencies_are_values_and_not_record_names() {
    let source = "values:\n    config:\n        self:\n            config: port\n    port: 80\noutput:\n    port: config.self.config\n";
    let plan = check_all(source).unwrap();
    round_trip("nested fields", &plan);
    let source = "values:\n    a:\n        inner:\n            name: b\n    b: a\n";
    let errors = check_all(source).unwrap_err();
    assert_eq!(errors[0].code.to_string(), "RCL2008");
    for (source, code, at) in [
        ("output: int =\n    x: 1\n", "RCL2301", (2, 5)),
        (
            "output: map[int] =\n    x: 1\n    x: 2\n",
            "RCL2204",
            (3, 5),
        ),
        ("output:\n    x: 1\n    \"x\": 2\n", "RCL2204", (3, 5)),
        (
            "output: map[int] =\n    \"x\": \"bad\"\n",
            "RCL2301",
            (2, 10),
        ),
    ] {
        let errors = check_all(source).unwrap_err();
        assert_eq!(errors[0].code.to_string(), code, "{source}");
        assert_eq!(
            (errors[0].position.line, errors[0].position.column),
            at,
            "{source}"
        );
    }
}

/// A plan reads back from its JSON form to the same plan and the same text.
fn round_trip(name: &str, plan: &Plan) {
    let json = plan.to_json();
    let read = Plan::from_json(&json).unwrap_or_else(|e| panic!("{name}: {e}\n{json}"));
    assert_eq!(&read, plan, "{name}");
    assert_eq!(read.to_json(), json, "{name}");
}

#[test]
fn a_checked_test_is_separate_from_the_scenario() {
    let source = r#"template greeting:
    text: "Hello"

test "Greeting":
    template: greeting
    expect: "Hello"
"#;
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    let cs = contracts();
    let checked = rcl_check::check_with_tests(&parsed, &cs, &Profile::all(&cs)).unwrap();
    assert_eq!(checked.tests.len(), 1);
    let test = &checked.tests[0];
    assert_eq!(test.name, "Greeting");
    assert_eq!((test.at.line, test.at.column), (4, 1));
    assert_eq!(test.expect.ty, Type::String);
    assert_eq!(checked.plan, check_all(source).unwrap());
    assert_eq!(
        checked.plan,
        check_all(source.split("test ").next().unwrap()).unwrap()
    );
    round_trip("template", &checked.plan);
}

#[test]
fn check_cases_of_slice_1() {
    let path = rcl_spec::dir().join("conformance/check/slice1.yaml");
    let cases = rcl_conformance::check_cases(&path).expect("the check cases of slice 1");
    assert!(cases.len() >= 40, "only {} cases", cases.len());
    let all = Profile::all(&contracts());
    let mut failed = Vec::new();
    for case in &cases {
        let profile = case.profile.as_ref().unwrap_or(&all);
        let got = check(&case.source, profile);
        match (&case.error, got) {
            (None, Ok(plan)) => round_trip(&case.name, &plan),
            (None, Err(diags)) => failed.push(format!("{}: rejected: {diags:?}", case.name)),
            (Some(want), Ok(_)) => failed.push(format!("{}: accepted, want {want:?}", case.name)),
            (Some(want), Err(diags)) => {
                let first = &diags[0];
                let got = (
                    first.code.to_string(),
                    first.position.line,
                    first.position.column,
                );
                if got != (want.code.clone(), want.line, want.column) {
                    failed.push(format!(
                        "{}: got {}:{} {}, want {}:{} {}: {}",
                        case.name, got.1, got.2, got.0, want.line, want.column, want.code, first
                    ));
                }
            }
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
fn run_cases_of_slice_1_are_accepted() {
    let path = rcl_spec::dir().join("conformance/run/slice1.yaml");
    let sources = rcl_conformance::sources(&path).expect("the run cases of slice 1");
    let linux = rcl_contract::profile("linux").expect("the profile linux");
    let mut failed = Vec::new();
    for (name, source) in &sources {
        match check(source, &linux) {
            Ok(plan) => round_trip(name, &plan),
            Err(diags) => failed.push(format!("{name}: {diags:?}")),
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn errors_of_slice_1() {
    let rows = [
        ("unknown name", "message who\n", "RCL2001", 1, 9),
        (
            "unknown field",
            "exec \"a\" as x\nmessage x.nope\n",
            "RCL2002",
            2,
            11,
        ),
        ("unknown operation", "exec.foo \"a\"\n", "RCL2004", 1, 6),
        ("unknown type", "param a: Unknown\n", "RCL2005", 1, 10),
        (
            "list without a type argument",
            "param a: list\n",
            "RCL2305",
            1,
            10,
        ),
        (
            "duplicate name",
            "param a: string\nvalues: a: \"x\"\n",
            "RCL2006",
            2,
            9,
        ),
        ("predeclared name", "param args: string\n", "RCL2006", 1, 7),
        (
            "cycle of values",
            "values:\n    b: a\n    a: b\n    c: \"x\"\n",
            "RCL2008",
            2,
            5,
        ),
        (
            "value bound later",
            "message x\nvalues: x: \"a\"\n",
            "RCL2009",
            1,
            9,
        ),
        (
            "result outside an output",
            "message result.text\n",
            "RCL2009",
            1,
            9,
        ),
        (
            "own name in the output",
            "exec \"a\" as x, output: x.text\n",
            "RCL2009",
            1,
            24,
        ),
        (
            "default that names its own parameter",
            "param a: int\nparam b: int = b\n",
            "RCL2008",
            2,
            7,
        ),
        (
            "default that names a value",
            "param a: int = b\nvalues: b: 1\n",
            "RCL2009",
            1,
            16,
        ),
        ("float literal", "message 1.5\n", "RCL2301", 1, 9),
        (
            "duration field",
            "exec \"a\" as x\nmessage x.duration\n",
            "RCL2301",
            2,
            9,
        ),
        (
            "primary argument too many",
            "message \"a\":\n    text: \"b\"\n",
            "RCL2204",
            2,
            5,
        ),
        (
            "operand of not",
            "message \"a\", when: not 1\n",
            "RCL2301",
            1,
            24,
        ),
        (
            "adding a string to an int",
            "values: a: 1 + \"x\"\n",
            "RCL2306",
            1,
            14,
        ),
        (
            "comparing an int with a string",
            "values: a: 1 == \"x\"\n",
            "RCL2306",
            1,
            14,
        ),
        ("empty list", "values: a: []\n", "RCL2307", 1, 12),
        (
            "elements without a common type",
            "values: a: [1, \"x\"]\n",
            "RCL2301",
            1,
            16,
        ),
        (
            "integer out of range",
            "values: a: 9223372036854775808\n",
            "RCL2308",
            1,
            12,
        ),
        (
            "constant overflow",
            "values: a: 9223372036854775807 + 1\n",
            "RCL4001",
            1,
            32,
        ),
        (
            "reading an optional binding after a guarded step",
            "param on: bool\nexec \"a\" as x, when: on\nvalues: t: x.text\nmessage t\n",
            "RCL2303",
            4,
            9,
        ),
        (
            "argument of args with a default",
            "param a: string = \"x\"\nmessage args.a\n",
            "RCL2303",
            2,
            9,
        ),
        (
            "nullable value in a list",
            "exec \"a\" as x\nexec \"b\", okCodes: [x.exitCode]\n",
            "RCL2304",
            2,
            21,
        ),
        (
            "typed output that does not fit",
            "output: int = \"a\"\n",
            "RCL2301",
            1,
            15,
        ),
        (
            "key that can be missing",
            "param a: string = \"x\"\nexec \"b\":\n    env: \"$(args.a)\": \"1\"\n",
            "RCL2303",
            3,
            13,
        ),
        (
            "two equal string keys",
            "exec \"a\":\n    env:\n        \"A\": \"1\"\n        'A': \"2\"\n",
            "RCL2204",
            4,
            9,
        ),
        (
            "two equal constant keys",
            "exec \"a\":\n    env: \"AB\": \"1\", AB: \"2\"\n",
            "RCL2204",
            2,
            21,
        ),
        (
            "the same name twice",
            "exec \"a\":\n    env:\n        k: \"1\"\n        k: \"2\"\n",
            "RCL2204",
            4,
            9,
        ),
        (
            "an insertion in a key of a block that is no map",
            "exec \"a\":\n    okCodes: \"$x\": 1\n",
            "RCL1204",
            2,
            14,
        ),
        (
            "parentheses in a key of a block that is no map",
            "exec \"a\":\n    okCodes: (x): 1\n",
            "RCL1101",
            2,
            14,
        ),
    ];
    let mut failed = Vec::new();
    for (case, source, code, line, column) in rows {
        match check_all(source) {
            Ok(_) => failed.push(format!("{case}: accepted")),
            Err(diags) => {
                let d = &diags[0];
                if (
                    d.code.to_string().as_str(),
                    d.position.line,
                    d.position.column,
                ) != (code, line, column)
                {
                    failed.push(format!("{case}: got {d}, want {code} at {line}:{column}"));
                }
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn accepted_sources_of_slice_1() {
    let rows = [
        (
            "constant and",
            "values: a: false and 9223372036854775807 + 1 == 0\n",
        ),
        (
            "params and args",
            "param a: string\nmessage params.a + args.a\n",
        ),
        (
            "comparison with an empty list",
            "values: a: [\"x\"]\nmessage \"b\", when: a != []\n",
        ),
        (
            "result in the output",
            "exec \"a\" as x:\n    output: string = result.text\noutput: x.output\n",
        ),
        (
            "null compared",
            "exec \"a\" as x\noutput: x.exitCode == 0\n",
        ),
        (
            "keys of a map from literals and interpolation",
            "values: k: \"A\"\nexec \"a\":\n    env:\n        \"C$k\": \"1\"\n        k: \"2\"\n        \"$(k)_B\": \"3\"\n",
        ),
    ];
    for (case, source) in rows {
        let plan = check_all(source).unwrap_or_else(|d| panic!("{case}: {d:?}"));
        round_trip(case, &plan);
    }
}

#[test]
fn an_error_of_a_constant_key_is_reported_once() {
    // Each row: a source with one key whose constant overflows.
    let rows = [
        (
            "a map of constants",
            "exec \"a\":\n    env:\n        \"$(9223372036854775807 + 1)\": \"1\"\n",
        ),
        (
            "a map with a name",
            "param k: string\nexec \"a\":\n    env:\n        \"$(9223372036854775807 + 1)\": \"1\"\n        k: \"2\"\n",
        ),
    ];
    for (case, source) in rows {
        let diags = check_all(source).expect_err(case);
        let got: Vec<String> = diags.iter().map(ToString::to_string).collect();
        assert_eq!(got.len(), 1, "{case}: {got:?}");
        assert_eq!(diags[0].code.to_string(), "RCL4001", "{case}: {got:?}");
    }
}

#[test]
fn the_plan_of_a_scenario() {
    let source = "\
## The unit to restart.
param unit: string
param skipRestart: bool = false

values:
    command: \"systemctl restart $unit\"

@[title]: \"Restarting $unit\"
exec \"systemctl restart '$unit'\" as restart:
    when: not skipRestart
    output: result.text

output: restart.skipped
";
    let plan = check_all(source).unwrap_or_else(|d| panic!("{d:?}"));
    let names: Vec<(&str, VarKind)> = plan
        .variables
        .iter()
        .map(|v| (v.name.as_str(), v.kind))
        .collect();
    assert_eq!(
        names,
        [
            ("unit", VarKind::Param),
            ("skipRestart", VarKind::Param),
            ("command", VarKind::Value),
            ("restart", VarKind::Result),
            ("result", VarKind::ResultBinding),
        ]
    );
    let options: Vec<(&str, Option<&str>)> = plan
        .command_line
        .iter()
        .map(|o| (o.option.as_str(), o.doc.as_deref()))
        .collect();
    assert_eq!(
        options,
        [
            ("unit", Some("The unit to restart.")),
            ("skip-restart", None)
        ]
    );
    let Some(Step::Operation(op)) = plan.scenario.steps.get(1) else {
        panic!("the second step is an operation");
    };
    assert_eq!(op.contract, "core/exec");
    assert_eq!(
        op.result_type,
        Type::Record("core/exec.result(string)".into())
    );
    assert!(op.guard.is_some() && op.output.is_some());
    let title = op.title.as_ref().expect("the title before the step");
    assert_eq!(title.at.to_string(), "main.rcl:8:11");
    let ExprKind::Command { words } = &op.args[0].value.kind else {
        panic!("cmd is a command line");
    };
    assert_eq!(words.len(), 3);
    assert!(matches!(&words[2].value.kind, ExprKind::Text { parts } if parts.len() == 1));
    round_trip("the scenario", &plan);
}

#[test]
fn syntax_errors_come_first() {
    let diags = check_all("message (\n").expect_err("a syntax error");
    assert_eq!(diags[0].code.to_string(), "RCL1008");
}

#[test]
fn options_are_lower_case_with_hyphens() {
    let rows = [
        ("name", "name"),
        ("configDir", "config-dir"),
        ("server_01", "server-01"),
        ("HTTPPort", "httpport"),
        ("port2Http", "port2-http"),
    ];
    for (name, want) in rows {
        let plan = check_all(&format!("param {name}: string\n"))
            .unwrap_or_else(|d| panic!("{name}: {d:?}"));
        assert_eq!(plan.command_line[0].option, want, "{name}");
    }
}

#[test]
fn accepted_syntax_cases_do_not_stop_the_checker() {
    let path = rcl_spec::dir().join("conformance/syntax/slice1.yaml");
    let cases = rcl_conformance::syntax_cases(&path).expect("the syntax cases of slice 1");
    for case in cases.iter().filter(|c| c.error.is_none()) {
        if let Ok(plan) = check_all(&case.source) {
            round_trip(&case.name, &plan);
        }
    }
}

#[test]
fn values_preserve_presence_separately_from_nullability() {
    use rcl_plan::Presence::{Optional, Present};

    let source = r#"param enabled: bool
param title: string? = null
param labels: map[string?]

values:
    supplied: args.title
    copied: (supplied)
    bound: title
    region: labels["region"]
    selected: bound if enabled else copied
    known: selected is present

output: [known, region is missing, bound is null, copied has value]
"#;
    let p = check_all(source).unwrap();
    round_trip("presence", &p);
    for (name, presence, ty) in [
        ("supplied", Optional, Type::nullable(Type::String)),
        ("copied", Optional, Type::nullable(Type::String)),
        ("bound", Present, Type::nullable(Type::String)),
        ("region", Optional, Type::nullable(Type::String)),
        ("selected", Optional, Type::nullable(Type::String)),
        ("known", Present, Type::Bool),
    ] {
        let v = p.variables.iter().find(|v| v.name == name).unwrap();
        assert_eq!(v.presence, presence, "{name}");
        assert_eq!(v.ty, ty, "{name}");
    }
}

#[test]
fn record_fields_propagate_presence_and_apply_declared_defaults_only_to_absence() {
    let source = r#"type Connection:
    label?: string?
    protocol: string? = "https"

param note: string? = null
values:
    c: Connection:
        label: args.note
        protocol: args.note
output:
    label: c.label
    inherited: c.protocol
    direct: args.note
"#;
    let p = check_all(source).unwrap();
    round_trip("optional values in records", &p);
    let output = p.scenario.output.as_ref().unwrap();
    let record = p.record(output.ty.record().unwrap()).unwrap();
    let flags: Vec<_> = record.fields.iter().map(|f| f.optional).collect();
    assert_eq!(flags, [true, false, true]);
    for (field, code) in [
        ("label: string?", "RCL2303"),
        ("label: int", "RCL2301"),
        ("label?: string", "RCL2304"),
        ("label: string = \"x\"", "RCL2304"),
    ] {
        let source = format!(
            "type T:\n    {field}\nparam note: string? = null\noutput: T =\n    label: args.note\n"
        );
        let d = &check_all(&source).unwrap_err()[0];
        assert_eq!(d.code.to_string(), code, "{source} {d:?}");
        assert_eq!((d.position.line, d.position.column), (5, 12));
    }
}

#[test]
fn values_that_can_be_missing_still_need_a_test_before_required_uses() {
    let source = "param m: map[int]\nvalues: v: m[\"absent\"]\n";
    for (line, word) in [
        ("output: v", "v"),
        ("output: (v)", "v"),
        ("output: m[\"k\"]", "m["),
        ("output: v == 0", "v"),
        ("output: [v]", "v"),
        ("output: \"value $v\"", "v\""),
        ("output: 1 if true else v", "1 if"),
        ("output: collect\n    each: item in [0]\n    item: v", "v"),
    ] {
        let errors = check_all(&format!("{source}{line}\n")).unwrap_err();
        let d = &errors[0];
        let last = line.lines().last().unwrap();
        assert_eq!(d.code.to_string(), "RCL2303", "{line}");
        assert_eq!(
            d.position.column as usize,
            1 + last.find(word).unwrap(),
            "{line}"
        );
    }
    let errors = check_all("output: undeclared is missing\n").unwrap_err();
    assert_eq!(errors[0].code.to_string(), "RCL2001");
}

#[test]
fn guards_narrow_the_correct_side_of_boolean_and_conditional_expressions() {
    let params = "param a: string? = null\nparam m: map[string?]\nparam xs: list[string?]\n";
    for expr in [
        "a != null and len(a) > 0",
        "null == a or len(a) > 0",
        "not (a is null) and trim(a) == a",
        "len(a) if not (a == null) else 0",
        "0 if a == null else len(a)",
        "args.a if args.a is present else null",
        "trim(args.a) if args.a is present and not (args.a is null) else \"\"",
        "\"\" if args.a is missing or args.a is null else trim(args.a)",
        "args.a is null and args.a == null",
        "args.a has value and (args.a has value and len(args.a) > 0)",
        "m[\"k\"] has value and len(m[\"k\"]) > 0",
        "xs[0] is null or len(xs[0]) > 0",
        "trim(xs[1]) if xs[0 + 1] has value else \"\"",
        "m[\"k\"] if m[\"k\"] is present else null",
    ] {
        let p = check_all(&format!("{params}output: {expr}\n"))
            .unwrap_or_else(|e| panic!("{expr}: {e:?}"));
        round_trip(expr, &p);
    }
}

#[test]
fn guards_do_not_escape_or_apply_to_other_paths() {
    let params = "param a: string? = null\nparam key: string\nparam m: map[string?]\n";
    for (expr, code) in [
        ("len(args.a) if args.a is present else 0", "RCL2304"),
        ("len(args.a) if not (args.a is null) else 0", "RCL2303"),
        ("m[key] has value and len(m[key]) > 0", "RCL2303"),
        ("m[\"a\"] has value and len(m[\"b\"]) > 0", "RCL2303"),
        ("a is null and len(a) > 0", "RCL2304"),
        ("a != null or len(a) > 0", "RCL2304"),
        ("len(a) if a is null else 0", "RCL2304"),
        ("len(a) if a != null else len(a)", "RCL2304"),
        ("len(a) if a != null or true else 0", "RCL2304"),
        ("len(a) if args.a has value else 0", "RCL2304"),
        ("(a != null and len(a) > 0) or len(a) > 0", "RCL2304"),
    ] {
        let errors = check_all(&format!("{params}output: {expr}\n")).unwrap_err();
        assert_eq!(errors[0].code.to_string(), code, "{expr}");
    }
    let errors = check_all(&format!(
        "{params}message a, when: a has value\nmessage a\n"
    ))
    .unwrap_err();
    assert_eq!(errors[0].code.to_string(), "RCL2304");
    assert_eq!(errors[0].position.line, 5);
}

#[test]
fn guards_apply_to_operations_and_collect_bodies() {
    let source = r#"param a: string? = null
param items: list[string?]
exec ["echo", a] as probe:
    output: a + result.text
    when: a has value
values:
    indexed: collect
        each: item in items
        when: item has value
        key: trim(item)
        item: len(item)
output: probe.text if probe.succeeded else "skipped"
"#;
    let p = check_all(source).unwrap();
    round_trip("guarded operation and collect", &p);
    for condition in ["not probe.skipped", "probe.changed has value"] {
        let errors = check_all(&source.replace("probe.succeeded", condition)).unwrap_err();
        assert_eq!(errors[0].code.to_string(), "RCL2303");
    }
}

#[test]
fn type_tests_refine_only_stable_references_in_the_guarded_branch() {
    for source in [
        "param v: any\noutput: v.a[0].b + 1 if v.a[0].b is int else 0",
        "param v: any\noutput: v is int and v > 1",
        "param v: any\noutput: not (v is int) or v > 1",
        "param v: any\noutput: 1 if not (v is int) else v + 1",
        "param v: any\noutput: v.x + 1 if v.x is int? and v.x != null else 0",
        "param v: int?\noutput: v + 1 if v is int else 0",
        "param v: map[any]\noutput: v[\"a\"] + 2 if v[\"a\"] is int else 0",
        "param v: any\nmessage v, when: v is string",
        "param v: list[any]\noutput: collect\n    each: item in v\n    when: item is int\n    item: item + 1",
    ] {
        let p = check_all(source).unwrap_or_else(|d| panic!("{source} {d:?}"));
        round_trip(source, &p);
    }
    for source in [
        "param v: any\noutput: v + 1 if not (v is int) else 0",
        "param v: any\noutput: v is int or v > 1",
        "param v: any\noutput: v.x + 1 if v.y is int else 0",
        "param v: any\nparam i: int\noutput: v[i] + 1 if v[i] is int else 0",
        "param v: any\noutput: v.x + 1 if v.x is int? else 0",
        "param v: any\nmessage v, when: v is string\nmessage v",
    ] {
        assert!(check_all(source).is_err(), "{source}");
    }
}

#[test]
fn type_tests_check_structure_and_reject_impossible_targets() {
    let source = r#"type Source:
    id: any
    host: string
    note?: string
type Target:
    host: string
    id: int
param rows: list[Source]?
output: rows[0].id + 1 if rows is list[Target] else 0
"#;
    let p = check_all(source).unwrap();
    round_trip("record type guard", &p);
    for invalid in [
        source.replace("note?:", "note:"),
        source.replace("    id: int", "    id?: int"),
        source.replace("    id: int", "    id: int\n    extra?: string"),
        source.replace("    id: any", "    id: float"),
        "param v: int\noutput: v is float".into(),
        "param v: list[int]\noutput: v is list[any]".into(),
        "param v: int\noutput: v is int?".into(),
    ] {
        let errors = check_all(&invalid).unwrap_err();
        assert_eq!(
            errors[0].code.to_string(),
            "RCL2306",
            "{invalid} {errors:?}"
        );
    }
}

#[test]
fn type_test_plans_validate_target_result_and_guarded_reads() {
    use rcl_plan::PresenceTest;
    let source = "param n: int?\noutput: n is int";
    let p = check_all(source).unwrap();
    for invalid in [
        Type::String,
        Type::Any,
        Type::Null,
        Type::Record("Unknown".into()),
    ] {
        let mut bad = p.clone();
        let ExprKind::Test { test, .. } = &mut bad.scenario.output.as_mut().unwrap().kind else {
            panic!()
        };
        *test = PresenceTest::Is(invalid);
        assert!(bad.validate().is_err());
    }
    let mut bad = p.clone();
    bad.scenario.output.as_mut().unwrap().ty = Type::Int;
    assert!(bad.validate().is_err());
    let mut guarded = check_all("param x: any\noutput: x if x is int else 0").unwrap();
    let ExprKind::Conditional { value, .. } = &mut guarded.scenario.output.as_mut().unwrap().kind
    else {
        panic!()
    };
    assert_eq!(value.ty, Type::Int);
    let ExprKind::Narrow { present, .. } = &mut value.kind else {
        panic!()
    };
    *present = false;
    assert!(guarded.validate().is_err());
}

#[test]
fn type_tests_of_constants_use_exact_runtime_kinds() {
    for (expr, expected) in [
        ("1 is int", true),
        ("convert[any](1) is float", false),
        ("convert[any]([1, 2]) is list[int]", true),
        ("convert[any]([1, 2]) is list[string]", false),
        ("first(values(map[any] {})) is any", false),
    ] {
        let p = check_all(&format!("output: {expr}")).unwrap_or_else(|d| panic!("{expr} {d:?}"));
        let out = p.scenario.output.as_ref().unwrap();
        assert_eq!(
            eval(out).unwrap(),
            Some(rcl_fold::Value::bool(expected)),
            "{expr}"
        );
    }
}

#[test]
fn guards_keep_the_original_type_and_validate_the_narrowed_view() {
    let good = check_all("param a: int? = null\noutput: a if a != null else 0\n").unwrap();
    round_trip("narrowed parameter", &good);
    for bad in 0..3 {
        let mut p = good.clone();
        let out = p.scenario.output.as_mut().unwrap();
        let ExprKind::Conditional { value: branch, .. } = &mut out.kind else {
            panic!()
        };
        let ExprKind::Narrow { value, present } = &mut branch.kind else {
            panic!()
        };
        assert_eq!(value.ty, Type::nullable(Type::Int));
        assert_eq!(branch.ty, Type::Int);
        assert!(!*present);
        match bad {
            0 => value.ty = Type::nullable(Type::Bool),
            1 => value.ty = Type::Int,
            _ => value.kind = ExprKind::Null,
        }
        assert!(p.validate().is_err());
    }
}

#[test]
fn presence_tests_treat_false_zero_and_empty_values_as_supplied() {
    for (expr, flags) in [
        ("null", [false, true, true, false]),
        ("false", [false, true, false, true]),
        ("0", [false, true, false, true]),
        ("\"\"", [false, true, false, true]),
        ("[1]", [false, true, false, true]),
    ] {
        for (predicate, want) in ["is missing", "is present", "is null", "has value"]
            .into_iter()
            .zip(flags)
        {
            let source = format!("output: {expr} {predicate}\n");
            let p = check_all(&source).unwrap();
            let out = p.scenario.output.as_ref().unwrap();
            let value = eval(out).unwrap().unwrap();
            assert_eq!(value.as_bool(), Some(want), "{source}");
        }
    }
}

#[test]
fn dynamic_lookups_use_the_operator_position_and_validate_key_and_container_types() {
    use rcl_plan::BinaryOp;
    for (form, column, expected, other) in [
        ("v.a", 10, BinaryOp::AnyField, BinaryOp::AnyIndex),
        ("v  . a", 12, BinaryOp::AnyField, BinaryOp::AnyIndex),
        ("v[\"a\"]", 10, BinaryOp::AnyField, BinaryOp::AnyIndex),
        ("v[0]", 10, BinaryOp::AnyIndex, BinaryOp::AnyField),
    ] {
        let source = format!("param v: any\noutput: {form} is present\n");
        let p = check_all(&source).unwrap();
        round_trip("dynamic read", &p);
        for case in 0..3 {
            let mut bad = p.clone();
            let ExprKind::Test { operand, .. } = &mut bad.scenario.output.as_mut().unwrap().kind
            else {
                panic!("test")
            };
            assert_eq!(operand.ty, Type::Any);
            assert_eq!((operand.at.line, operand.at.column), (2, column));
            let ExprKind::Binary { op, left, .. } = &mut operand.kind else {
                panic!("dynamic read")
            };
            assert_eq!(*op, expected);
            match case {
                0 => *op = other,
                1 => left.ty = Type::Bool,
                _ => operand.ty = Type::String,
            }
            assert!(bad.validate().is_err());
        }
    }
}

#[test]
fn dynamic_lookups_propagate_absence_and_share_constant_field_guards() {
    let source = r#"param v: any = null
param key: string
values:
    nested: args.v.items[0].name
output:
    selected: v["items"][0].name if v.items[0]["name"] is present else "-"
    empty: nested is missing
    chosen: v[key][0] ?? null
"#;
    round_trip("dynamic navigation", &check_all(source).unwrap());
    for (expr, code, col) in [
        ("v[false] is missing", "RCL2301", 11),
        ("v.name", "RCL2303", 9),
        ("v.a if v.b is present else 0", "RCL2303", 9),
        ("v[v.name] is present", "RCL2301", 11),
        ("v[null] is present", "RCL2304", 11),
    ] {
        let source = format!("param v: any\noutput: {expr}\n");
        let d = &check_all(&source).unwrap_err()[0];
        assert_eq!(d.code.to_string(), code, "{expr} {d:?}");
        assert_eq!((d.position.line, d.position.column), (2, col), "{expr}");
    }
}

#[test]
fn map_dot_reads_use_a_literal_key_at_the_source_position() {
    for (access, key_column) in [("m.region", 11), (r#"m["region"]"#, 11)] {
        let source =
            format!("param m: map[int?]\nparam region: string\noutput: {access} has value\n");
        let p = check_all(&source).unwrap();
        round_trip(access, &p);
        let ExprKind::Test { operand, .. } = &p.scenario.output.as_ref().unwrap().kind else {
            panic!()
        };
        assert_eq!(operand.ty, Type::nullable(Type::Int));
        assert_eq!((operand.at.line, operand.at.column), (3, 10));
        let ExprKind::Binary {
            op: rcl_plan::BinaryOp::MapIndex,
            right,
            ..
        } = &operand.kind
        else {
            panic!()
        };
        assert!(matches!(&right.kind, ExprKind::String { value } if value == "region"));
        assert_eq!((right.at.line, right.at.column), (3, key_column));
    }
}

#[test]
fn map_dot_reads_share_constant_guards_and_require_a_present_map() {
    let source = r#"param m: map[string?]
param n: map[map[any]]
output:
    a: len(m["k"]) if m.k has value else 0
    b: len(m.k) if m["k"] has value else 0
    c: n.app.x + 1 if n["app"] is present and n.app["x"] is int else 0
    d: n["app"]["x"] + 1 if n.app is present and n["app"].x is int else 0
"#;
    round_trip("map reads", &check_all(source).unwrap());
    for (ty, expr, code, col) in [
        ("map[string]", "m.key", "RCL2303", 9),
        ("map[string]?", "m.key ?? \"\"", "RCL2304", 9),
        ("map[map[int]]", "m.app.name ?? 0", "RCL2303", 9),
        (
            "map[string]",
            "len(m.key) if m[key] is present else 0",
            "RCL2303",
            13,
        ),
        (
            "map[string]",
            "len(m[key]) if m.key is present else 0",
            "RCL2303",
            13,
        ),
        ("int", "m.key", "RCL2002", 11),
    ] {
        let text = format!("param m: {ty}\nparam key: string\noutput: {expr}\n");
        let d = &check_all(&text).unwrap_err()[0];
        assert_eq!(d.code.to_string(), code, "{expr} {d:?}");
        assert_eq!((d.position.line, d.position.column), (3, col), "{expr}");
    }
}

#[test]
fn invalid_map_reads_and_presence_tests_do_not_reach_the_pack() {
    let good = check_all("param m: map[string]\noutput: m[\"k\"] has value\n").unwrap();
    for change in 0..4 {
        let mut p = good.clone();
        let out = p.scenario.output.as_mut().unwrap();
        let ExprKind::Test { operand, .. } = &mut out.kind else {
            panic!()
        };
        let ExprKind::Binary { left, right, .. } = &mut operand.kind else {
            panic!()
        };
        match change {
            0 => out.ty = Type::String,
            1 => operand.ty = Type::Int,
            2 => left.ty = Type::list(Type::String),
            _ => right.ty = Type::Int,
        }
        assert!(p.validate().is_err());
    }
}

#[test]
fn the_command_line_keeps_primary_and_nested_type_information() {
    let source = "params:\n    ## Host names.\n    primary servers: list[string]\n    labels: map[list[int?]]?\nparam timeout: duration\noutput: list[string] = servers\n";
    let plan = check_all(source).unwrap();
    let options = &plan.command_line;
    assert_eq!(options.len(), 3);
    assert!(options[0].primary);
    assert_eq!(options[0].doc.as_deref(), Some("Host names."));
    assert!(options[1..].iter().all(|o| !o.primary));
    assert_eq!(
        plan.var(options[1].param).ty.to_string(),
        "map[list[int?]]?"
    );
    assert_eq!(plan.var(options[2].param).ty, Type::Duration);
    round_trip("parameters", &plan);
}

#[test]
fn wrong_type_arguments_and_reserved_options_point_to_the_cause() {
    for (decl, code, column) in [
        ("v: list", "RCL2305", 10),
        ("v: int[string]", "RCL2305", 14),
        ("v: map[int, string]", "RCL2305", 19),
        ("v: list[Unknown]", "RCL2005", 15),
        ("dryRun: bool", "RCL2210", 7),
        ("secret_env: string", "RCL2210", 7),
        ("reconnectTimeout: duration", "RCL2210", 7),
        ("version: int", "RCL2210", 7),
    ] {
        let errors = check_all(&format!("param {decl}\n")).unwrap_err();
        assert_eq!(errors.len(), 1, "{decl}: {errors:?}");
        assert_eq!(errors[0].code.to_string(), code, "{decl}");
        assert_eq!(errors[0].position.column, column, "{decl}");
    }
}

#[test]
fn an_inventory_parameter_takes_the_hosts_and_no_option_of_its_own() {
    type Row = (&'static str, Option<(&'static str, u32, u32)>);
    let rows: [Row; 6] = [
        (
            "param inventory: Inventory\noutput: [h.port for h in inventory.hosts]\n",
            None,
        ),
        (
            "param hosts: list[Host]\noutput: [h.name for h in hosts]\n",
            None,
        ),
        (
            "param all: Inventory\nparam limit: int = 1\n",
            Some(("RCL2210", 2, 7)),
        ),
        (
            "param all: Inventory\nparam web: Inventory\n",
            Some(("RCL2211", 2, 7)),
        ),
        ("param host: Host[string]\n", Some(("RCL2305", 1, 18))),
        (
            "type Host:\n    id: int\n\nparam host: Host\noutput: host.id\n",
            None,
        ),
    ];
    for (source, expected) in rows {
        match (check_all(source), expected) {
            (Ok(_), None) => {}
            (Err(errors), Some((code, line, column))) => {
                assert_eq!(errors.len(), 1, "{source}: {errors:?}");
                assert_eq!(errors[0].code.to_string(), code, "{source}");
                assert_eq!(
                    (errors[0].position.line, errors[0].position.column),
                    (line, column),
                    "{source}"
                );
            }
            (result, _) => panic!("{source}: {result:?}"),
        }
    }
    // The prelude type comes from the core contract; a declared record of
    // the same name stays the scenario's own.
    for (source, name) in [
        ("param inventory: Inventory\n", "core/Inventory"),
        ("param host: Host\n", "core/Host"),
        ("type Host:\n    id: int\n\nparam host: Host\n", "Host"),
    ] {
        let plan = check_all(source).unwrap();
        assert_eq!(
            plan.var(plan.scenario.params[0].var).ty,
            Type::Record(name.into()),
            "{source}"
        );
    }
}

#[test]
fn scalar_calls_and_integer_multiplication() {
    let source = "param raw: string\noutput: parse[int](text: raw) * 2 + 1\n";
    let p = check_all(source).unwrap();
    round_trip("parse", &p);
    let output = p.scenario.output.as_ref().unwrap();
    let ExprKind::Binary {
        op: rcl_plan::BinaryOp::Add,
        left,
        ..
    } = &output.kind
    else {
        panic!("{output:?}")
    };
    let ExprKind::Binary {
        op: rcl_plan::BinaryOp::Mul,
        left: call,
        ..
    } = &left.kind
    else {
        panic!("{left:?}")
    };
    assert_eq!(call.ty, Type::Int);
    assert_eq!(call.at.column, 9);
    assert_eq!(left.at.column, 31);
    assert!(matches!(call.kind, ExprKind::Parse { .. }));
    for s in [
        r#"parse[bool]("true")"#,
        r#"parse[string]("hello")"#,
        r#""$(parse[duration]("2s"))""#,
        r#"false and parse[int]("bad") == 0"#,
        r#"true or 9223372036854775807 * 2 == 0"#,
    ] {
        let plan = check_all(&format!("output: {s}\n")).unwrap_or_else(|d| panic!("{s}: {d:?}"));
        round_trip(s, &plan);
    }
}

#[test]
fn document_decoders_fold_typed_selections_and_keep_the_parameter_order() {
    for source in [
        "output: json.decode[int](at: \"/a~1b/0/m~0n\", text: '{\"a/b\":[{\"m~n\":7}]}') == 7",
        "output: yaml.decode[string](\"version: 1.20\", at: \"/version\") == \"1.20\"",
        "output: ('[2,3]' |> json.decode[list[int]]) == [2,3]",
        "output: (yaml.decode[map[int]](\"n: 2\")[\"n\"] ?? 0) == 2",
        "output: json.decode[int?](\"null\") is null",
        "output: json.decode('1') is int",
        "output: json.decode[any]('1') is int",
        "output: yaml.decode(\"1.20\") is float",
        "output: yaml.decode[any](\"1.20\") is float",
        "output: true or json.decode[bool](\"invalid\")",
    ] {
        let plan = check_all(source).unwrap_or_else(|e| panic!("{source} {e:?}"));
        round_trip(source, &plan);
        let value = eval(plan.scenario.output.as_ref().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(value.as_bool(), Some(true), "{source}");
    }
}

#[test]
fn document_decoders_supply_any_before_inference_and_preserve_the_call() {
    for call in [
        "json.decode(raw)",
        "json.decode(text: raw)",
        "yaml.decode(at: \"/key\", text: raw)",
        "raw |> json.decode",
        "raw |> yaml.decode()",
        "raw |> yaml.decode(at: \"/key\")",
    ] {
        for expr in [call.to_string(), call.replace(".decode", ".decode[any]")] {
            let source = format!("param raw: string\noutput: {expr}\n");
            let plan = check_all(&source).unwrap_or_else(|e| panic!("{expr} {e:?}"));
            round_trip(&source, &plan);
            let output = plan.scenario.output.as_ref().unwrap();
            assert_eq!(output.ty, Type::Any, "{source}");
            let ExprKind::Call {
                args,
                argument_indices,
                ..
            } = &output.kind
            else {
                panic!("expected a decode call for {expr}")
            };
            assert_eq!(args.len(), 2);
            if expr.contains("(at:") && expr.contains("text:") {
                assert_eq!(argument_indices, &[1, 0]);
            } else {
                assert!(argument_indices.is_empty(), "{expr}");
            }
            if !expr.contains("at:") {
                assert!(matches!(&args[1].kind, ExprKind::String { value } if value.is_empty()));
            }
        }
    }
}

#[test]
fn document_decoders_validate_type_arguments_binding_format_and_document_errors() {
    for (expr, code, word) in [
        ("json.decode()", "RCL2203", "json"),
        ("json.decode(1)", "RCL2301", "1"),
        ("json.decode('1', text: '1')", "RCL2204", "text"),
        ("json.decode('1', at: '/~2')", "RCL4005", "json"),
        ("1 |> yaml.decode", "RCL2302", "yaml"),
        ("json.decode('{')", "RCL6101", "json"),
        (r#"yaml.decode("a: 1\na: 2")"#, "RCL6102", "yaml"),
        ("parse('1')", "RCL2305", "parse"),
        ("bind('1')", "RCL2305", "bind"),
        ("convert('1')", "RCL2305", "convert"),
        ("yaml.decode[int, bool]('1')", "RCL2305", "bool"),
        ("json.decode[int](\"1\", \"\")", "RCL2201", "\"\""),
        ("yaml.decode[int](at: \"\")", "RCL2203", "yaml"),
        ("json.decode[int](other: \"1\")", "RCL2202", "other"),
        (
            "json.decode[int](at: \"/~3\", text: \"{}\")",
            "RCL4005",
            "json",
        ),
        (
            "true or json.decode[bool](\"1\", at: \"bad\")",
            "RCL4005",
            "json",
        ),
        ("1 |> json.decode[int]()", "RCL2302", "json"),
        ("json.decode[int](at: 3, text: \"1\")", "RCL2301", "3"),
        ("json.decode(\"1\", at: unknown)", "RCL2001", "unknown"),
        ("json.decode[int]('true')", "RCL6103", "json"),
        (
            "json.decode[int]('{\"x\":1}', at: \"/y\")",
            "RCL6104",
            "json",
        ),
        ("json.decode[int]('{')", "RCL6101", "json"),
        ("json.decode[any]('{\"x\":1,\"x\":2}')", "RCL6102", "json"),
        ("yaml.decode[int](\"1\\n---\\n2\")", "RCL6105", "yaml"),
    ] {
        let line = format!("output: {expr}");
        let d = &check_all(&line).unwrap_err()[0];
        assert_eq!(d.code.to_string(), code, "{line} {d:?}");
        assert_eq!(
            d.position.column as usize,
            1 + line.find(word).unwrap(),
            "{line} {d:?}"
        );
    }
}

#[test]
fn document_decoders_require_a_schema_and_two_strings_in_the_plan() {
    let source = "param data: string\noutput: json.decode[int](data)\n";
    let mut plan = check_all(source).unwrap();
    round_trip(source, &plan);
    let output = plan.scenario.output.as_mut().unwrap();
    let rcl_plan::ExprKind::Call {
        args,
        argument_indices,
        ..
    } = &mut output.kind
    else {
        panic!("expected a decode call");
    };
    assert!(argument_indices.is_empty());
    assert_eq!(args.len(), 2);
    assert!(matches!(&args[1].kind, rcl_plan::ExprKind::String { value } if value.is_empty()));
    for result in [
        rcl_plan::Type::Null,
        rcl_plan::Type::list(rcl_plan::Type::Null),
    ] {
        assert!(!rcl_plan::valid_call(
            "json.decode",
            args,
            argument_indices,
            &result
        ));
    }
    args.pop();
    assert!(plan.validate().is_err());
}

#[test]
fn invalid_calls_report_one_error_in_the_order_of_the_contract() {
    for (expr, code, mark) in [
        ("other(1)", "RCL2003", "other"),
        ("parse(bad)", "RCL2001", "bad"),
        ("parse()", "RCL2305", "parse"),
        ("parse[int, string](1, 2)", "RCL2305", "string"),
        ("parse[int](1, 2)", "RCL2201", "2"),
        ("parse[int](value: 1)", "RCL2202", "value"),
        ("parse[int](1, text: 2)", "RCL2204", "text"),
        ("parse[list[int]]()", "RCL2203", "parse"),
        ("parse[list[int]](1)", "RCL2305", "list"),
        ("parse[int?](1)", "RCL2305", "int?"),
        ("parse[Foo](1)", "RCL2005", "Foo"),
        ("parse[int](1)", "RCL2301", "1"),
        ("parse[int]([])", "RCL2301", "[]"),
        ("parse[int](raw)", "RCL2304", "raw"),
        ("raw * 2", "RCL2306", "*"),
        ("9223372036854775807 * 2", "RCL4001", "*"),
        (r#"parse[int]("sensitive")"#, "RCL4006", "parse"),
        (r#"count + parse[int]("sensitive")"#, "RCL4006", "parse"),
    ] {
        let source = format!("param raw: string?\nparam count: int\noutput: {expr}\n");
        let d = check_all(&source).unwrap_err();
        assert_eq!(d.len(), 1, "{expr}: {d:?}");
        let got = &d[0];
        let column = 9 + u32::try_from(expr.find(mark).unwrap()).unwrap();
        assert_eq!(
            (got.code.to_string(), got.position.line, got.position.column),
            (code.to_owned(), 3, column),
            "{expr}: {d:?}"
        );
        assert!(!got.to_string().contains("sensitive"));
    }
    let errors = check_all("output: other(unknown, nope)\n").unwrap_err();
    let codes: Vec<_> = errors.iter().map(|d| d.code.to_string()).collect();
    assert_eq!(codes, ["RCL2003", "RCL2001", "RCL2001"]);
}

#[test]
fn a_plan_cannot_change_the_signature_of_a_call_or_an_operator() {
    let mut p = check_all("param raw: string\noutput: parse[int](raw) * 3\n").unwrap();
    let mut wrong = p.clone();
    wrong.scenario.output.as_mut().unwrap().ty = Type::Bool;
    assert!(wrong.validate().is_err());
    let ExprKind::Binary { left, .. } = &mut p.scenario.output.as_mut().unwrap().kind else {
        unreachable!()
    };
    let ExprKind::Parse { text } = &mut left.kind else {
        unreachable!()
    };
    text.ty = Type::Int;
    assert!(p.validate().is_err());
}

#[test]
fn template_slots_are_local_and_initializers_follow_their_dependencies() {
    let source = r#"param first: string
template calc:
    param first: int = second + 1
    param second: int = 2
    param third: int
    values:
        label: "[$count]"
        count: first * third
    text: label

output: render(calc, third: 3, second: 4)
"#;
    let p = check_all(source).unwrap();
    round_trip("render", &p);
    let t = &p.templates[0];
    assert_eq!(t.param_count(), 3);
    assert_eq!(p.variables.len(), 1);
    assert_eq!(t.variables.len(), 5);
    assert_eq!(
        t.params
            .iter()
            .map(|p| (p.var, p.default.is_some(), p.reads.as_slice()))
            .collect::<Vec<_>>(),
        [(0, true, &[1][..]), (1, true, &[]), (2, false, &[])]
    );
    assert_eq!(t.bindings.iter().map(|b| b.var).collect::<Vec<_>>(), [4, 3]);
    let output = p.scenario.output.as_ref().unwrap();
    let ExprKind::Render { target, args } = &output.kind else {
        panic!("{output:?}")
    };
    assert_eq!(target, &t.id);
    assert_eq!(args.iter().map(|arg| arg.slot).collect::<Vec<_>>(), [2, 1]);
    let mut broken = p.clone();
    broken.templates[0].params[0].var = 4;
    assert!(broken.validate().is_err());
    let mut broken = p.clone();
    broken.templates.clear();
    assert!(broken.validate().is_err());
    for slot in [0, 1, 3, 10] {
        let mut broken = p.clone();
        let ExprKind::Render { args, .. } = &mut broken.scenario.output.as_mut().unwrap().kind
        else {
            unreachable!()
        };
        args[0].slot = slot;
        assert!(broken.validate().is_err(), "slot {slot}");
    }
}

#[test]
fn template_references_in_defaults_and_tests_obey_their_own_scope() {
    for (source, code, line, column) in [
        (
            "template a:\n    param x: string = render(b)\n    text: x\ntemplate b:\n    text: render(a)\n",
            "RCL2008",
            1,
            10,
        ),
        (
            "param secretValue: string\ntemplate a:\n    text: \"x\"\ntest \"a\":\n    template: a\n    expect: secretValue\n",
            "RCL2009",
            6,
            13,
        ),
        (
            "template a:\n    param x: string\n    text: x\ntest \"a\":\n    template: a\n    input:\n        x: params.x\n    expect: \"x\"\n",
            "RCL2009",
            7,
            12,
        ),
        (
            "template a:\n    param x: int\n    text: \"$x\"\noutput: render(a, parse[int](\"oops\"))\n",
            "RCL4006",
            4,
            19,
        ),
    ] {
        let errors = check_all(source).unwrap_err();
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        let d = &errors[0];
        assert_eq!(
            (d.code.to_string(), d.position.line, d.position.column),
            (code.to_owned(), line, column),
            "{source}: {errors:?}"
        );
    }
}

/// A marker fits the type of its parameter, written or given by the
/// default, or its nullable form (language.md, section 6.7).
#[test]
fn a_marker_needs_the_type_of_its_table() {
    let fits = "param single names: list[int]? = null\nparam command check = [\"true\"]\n\
                param utf8 key: bytes? = null\n\nmessage \"ready\"\n";
    assert!(check_all(fits).is_ok(), "{:?}", check_all(fits).err());
    for (source, column) in [
        ("param single name = \"web\"\n", 7),
        ("param command ports: list[int]\n", 7),
        ("params:\n    primary utf8 keys: list[bytes]\n", 13),
    ] {
        let errors = check_all(&format!("{source}\nmessage \"ready\"\n")).unwrap_err();
        let first = &errors[0];
        assert_eq!(
            (first.code.to_string(), first.position.column),
            ("RCL2301".to_owned(), column),
            "{source}"
        );
    }
}

#[test]
fn sections_bind_their_texts_then_their_separators_after_what_they_read() {
    let source = r#"template hosts:
    param names: list[string]

    section hosts:
        each: n in names
        when: n != ""
        separator: joiner + "!"
        text: n

    values:
        joiner: "-"

    section count:
        text: "$(len(hosts))"

    text: f|
        $[hosts]
        $[(hosts)]
        $[sort(hosts)]
        $[count]

output: render(hosts, ["b", "a"])
"#;
    let p = check_all(source).unwrap();
    round_trip("sections", &p);
    let t = &p.templates[0];
    let names: Vec<_> = t.variables.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["names", "hosts", "hosts", "joiner", "count", "n"]);
    assert_eq!(t.variables[2].ty, Type::String);
    assert_eq!(
        t.bindings.iter().map(|b| b.var).collect::<Vec<_>>(),
        [3, 1, 2, 4]
    );
    assert!(matches!(t.bindings[1].value.kind, ExprKind::Collect { .. }));
    let ExprKind::Block { parts, fragments } = &t.body.kind else {
        panic!("{:?}", t.body)
    };
    assert_eq!(
        fragments
            .iter()
            .map(|f| (f.index, f.separator))
            .collect::<Vec<_>>(),
        [(0, true), (2, true), (4, false), (5, false)]
    );
    for index in [1, 3] {
        assert!(
            matches!(parts[index].kind, ExprKind::Var { var: 2 }),
            "{:?}",
            parts[index]
        );
    }
}

#[test]
fn a_guard_keeps_the_separator_of_the_section_that_it_narrows() {
    let source = r#"template t:
    param names: list[string]

    section hosts:
        each: n in names
        separator: ","
        text: "$n"

    data: collect
        each: n in names
        when: hosts has value
        item: f|
            $[hosts]

output: render(t, ["a", "b"])
"#;
    let p = check_all(source).unwrap();
    let ExprKind::Collect { item, .. } = &p.templates[0].body.kind else {
        panic!("{:?}", p.templates[0].body)
    };
    let ExprKind::Block { fragments, .. } = &item.kind else {
        panic!("{item:?}")
    };
    assert!(fragments[0].separator, "{fragments:?}");
}

#[test]
fn templates_of_data_and_defaults_are_inferred_in_any_order() {
    // The data of `a` stops at `b` before it reaches `c` in a first pass,
    // and the default of `show` renders a template that is inferred later.
    let source = r#"template show:
    param x = render(number)

    text: "$x"

template a:
    data: render(b) + render(c)

template b:
    data: 1

template c:
    data: render(d)

template d:
    data: 2

template number:
    data: 7

output: [render(show), "$(render(a))"]
"#;
    let p = check_all(source).unwrap();
    let show = p.templates.iter().find(|t| t.id.name == "show").unwrap();
    assert_eq!(show.variables[0].ty, Type::Int);
    let a = p.templates.iter().find(|t| t.id.name == "a").unwrap();
    assert_eq!(a.body.ty, Type::Int);
}

#[test]
fn templates_of_data_return_the_type_of_their_data() {
    // A template of data without a declared type can be used before its
    // declaration, also by another one.
    let source = r#"template label:
    text: "$(render(wrap, 5)[0].double)"

template wrap:
    param a: int
    data: [render(pair, a)]

template pair:
    param a: int

    data:
        a: a
        double: a * 2

template target returns map[int]:
    data:
        "a": 1

output: [render(label), "$(len(render(target)))"]
"#;
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    let cs = contracts();
    let checked = rcl_check::check_with_tests(&parsed, &cs, &Profile::all(&cs)).unwrap();
    round_trip("data", &checked.plan);
    let result = |name: &str| {
        let t = checked.plan.templates.iter().find(|t| t.id.name == name);
        t.unwrap().body.ty.clone()
    };
    assert_eq!(result("target"), Type::map(Type::Int));
    assert_eq!(result("wrap"), Type::list(result("pair")));
    let pair = result("pair");
    let fields = &checked.plan.record(pair.record().unwrap()).unwrap().fields;
    assert_eq!(
        fields
            .iter()
            .map(|f| (f.name.as_str(), f.ty.clone()))
            .collect::<Vec<_>>(),
        [("a", Type::Int), ("double", Type::Int)]
    );
}

#[test]
fn section_and_data_rules_report_their_first_error() {
    for (source, code, line, column) in [
        // The separator does not see the names of each.
        (
            "template a:\n    param names: list[string]\n    section s:\n        each: n in names\n        separator: n\n        text: n\n    text: f|\n        $[s]\n",
            "RCL2001",
            5,
            20,
        ),
        // A separator takes part in the order of the values and sections.
        (
            "template a:\n    section s:\n        separator: x\n        text: \"a\"\n    values:\n        x: \"$(len(s))\"\n    text: x\n",
            "RCL2008",
            2,
            13,
        ),
        (
            "template a:\n    section s:\n        when: 1\n        text: \"a\"\n    text: \"b\"\n",
            "RCL2301",
            3,
            15,
        ),
        (
            "template a:\n    section s:\n        each: n in [1]\n        text: n\n    text: \"b\"\n",
            "RCL2301",
            4,
            15,
        ),
        ("template a:\n    data: null\n", "RCL2307", 2, 11),
        ("template a:\n    data: [null]\n", "RCL2307", 2, 12),
        (
            "template a returns int:\n    data:\n        x: 1\n",
            "RCL2301",
            3,
            9,
        ),
        // A data template whose data has an error has no type for a caller.
        (
            "template b:\n    text: \"$(render(a))\"\ntemplate a:\n    data: unknown\n",
            "RCL2001",
            4,
            11,
        ),
        (
            "template a:\n    data: render(b)\ntemplate b:\n    data: render(a)\n",
            "RCL2008",
            1,
            10,
        ),
    ] {
        let errors = check_all(source).unwrap_err();
        let d = &errors[0];
        assert_eq!(
            (d.code.to_string(), d.position.line, d.position.column),
            (code.to_owned(), line, column),
            "{source}: {errors:?}"
        );
    }
}

#[test]
fn a_guard_narrows_a_name_inserted_with_a_dollar_sign() {
    let guarded =
        "param proxy: string? = null\n\nmessage \"url=$proxy\":\n    when: proxy has value\n";
    check_all(guarded).unwrap();
    let errors = check_all("param proxy: string? = null\n\nmessage \"url=$proxy\"\n").unwrap_err();
    assert_eq!(
        (
            errors[0].code.to_string(),
            errors[0].position.line,
            errors[0].position.column
        ),
        ("RCL2304".to_owned(), 3, 15)
    );
}

// Groups, match steps, hooks and handlers are sequences of the plan
// (design/runtime.md of rnclang/rnclang, section 13). The validator accepts
// what the checker writes, and the JSON keeps all of it.
#[test]
fn sequences_of_steps_form_a_valid_plan() {
    let source = r#"param servers: list[string]
param family: string

handler restart:
    exec ["systemctl", "restart", "app"]

@[concurrency]: 2
@[maxFailures]: 1
exec ["deploy", server] as deploys:
    each: server in servers
    policy:
        timeout: 5m
        attempts: 3
        delay: 2s
        changedWhen: result.exitCode == 0
    notify: restart

group "Check" as check:
    policy:
        allowFail: true
    values:
        dir: "/opt/app"
    steps:
        exec ["test", "-d", dir] as probe
    output: probe.exitCode

match family as installed:
    "debian", "ubuntu":
        exec ["apt-get", "install", "-y", "app"] as apt
        output: apt.exitCode
    else:
        exec ["true"] as other
        output: 0

exec ["app", "migrate"]:
    on failure:
        message "migration failed: $(result.stderr ?? "")"
    always:
        message "done"

output: installed.output ?? -1
"#;
    let plan = check_all(source).unwrap_or_else(|d| panic!("{d:?}"));
    plan.validate().unwrap();
    round_trip("sequences", &plan);

    let handler = &plan.scenario.handlers[0];
    assert_eq!(handler.name, "restart");
    assert_eq!(handler.steps.steps.len(), 1);

    let kinds: Vec<&str> = plan
        .scenario
        .steps
        .iter()
        .map(|step| match step {
            Step::Values(_) => "values",
            Step::Session(_) => "session",
            Step::Operation(_) => "operation",
            Step::Group(_) => "group",
            Step::Match(_) => "match",
        })
        .collect();
    assert_eq!(kinds, ["operation", "group", "match", "operation"]);

    let Step::Operation(deploy) = &plan.scenario.steps[0] else {
        unreachable!()
    };
    assert!(deploy.each.is_some());
    assert!(deploy.concurrency.is_some() && deploy.max_failures.is_some());
    let policies: Vec<&str> = deploy.policies.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(policies, ["timeout", "attempts", "delay", "changedWhen"]);
    assert_eq!(deploy.notify[0].handler, handler.id);
    let tried = deploy.result.expect("changedWhen reads result");
    assert_eq!(plan.variables[tried as usize].kind, VarKind::ResultBinding);

    let Step::Group(group) = &plan.scenario.steps[1] else {
        unreachable!()
    };
    assert_eq!(group.policies[0].name, "allowFail");
    assert_eq!(group.steps.steps.len(), 2);
    assert!(group.steps.output.is_some());

    let Step::Match(installed) = &plan.scenario.steps[2] else {
        unreachable!()
    };
    assert_eq!(installed.cases.len(), 1);
    assert_eq!(installed.cases[0].patterns.len(), 2);
    assert!(
        installed
            .fallback
            .as_ref()
            .is_some_and(|f| f.output.is_some())
    );

    let Step::Operation(migrate) = &plan.scenario.steps[3] else {
        unreachable!()
    };
    let hooks = migrate.hooks.as_ref().expect("hooks");
    assert!(hooks.on_failure.is_some() && hooks.always.is_some());
    let published = hooks.result.expect("the hook reads result");
    assert_eq!(
        plan.variables[published as usize].kind,
        VarKind::ResultBinding
    );
}

// The names of a nested sequence stay inside it, and a group whose steps
// run at the same time hides a result from the steps of its batch
// (execution.md, sections 1 and 6.1).
#[test]
fn names_of_nested_sequences_follow_their_scopes() {
    let cases = [
        (
            "a name of a group outside",
            "group \"g\":\n    steps:\n        exec [\"a\"] as inner\n\nmessage inner.stdout\n",
            Some(("RCL2009", 5, 9)),
        ),
        (
            "a result of the same batch",
            "group \"g\":\n    concurrency: 2\n    steps:\n        exec [\"a\"] as first\n        message first.stdout\n",
            Some(("RCL2009", 5, 17)),
        ),
        (
            "a result of an earlier batch",
            "group \"g\":\n    concurrency: 2\n    steps:\n        exec [\"a\"] as first\n        values:\n            x: 1\n        message first.stdout\n",
            None,
        ),
        (
            "a group name in its own title",
            "group \"$(g.output)\" as g:\n    steps:\n        exec [\"a\"]\n",
            Some(("RCL2009", 1, 10)),
        ),
        (
            "a handler that notifies itself",
            "handler h:\n    exec [\"a\"]:\n        notify: h\n\nexec [\"b\"]:\n    notify: h\n",
            Some(("RCL2013", 3, 17)),
        ),
        (
            "an unknown handler",
            "exec [\"b\"]:\n    notify: missing\n",
            Some(("RCL2001", 2, 13)),
        ),
    ];
    for (name, source, want) in cases {
        let got = check_all(source).err().map(|diags| {
            let d = &diags[0];
            (d.code.to_string(), d.position.line, d.position.column)
        });
        let want = want.map(|(code, line, column)| (code.to_owned(), line, column));
        assert_eq!(got, want, "{name}");
    }
}

#[test]
fn a_script_is_a_literal_or_a_constant_expression() {
    for (source, expected) in [
        ("sh \"echo hi\"\n", None),
        ("sh upper(\"echo hi\") + \"; true\"\n", None),
        ("sh {text: \"echo hi\"}.text\n", None),
        ("param n: string\n\nsh \"echo $n\"\n", None),
        ("param n: string\n\nsh n\n", Some(("RCL2208", 3, 4))),
        (
            "param n: string\n\nsh \"echo \" + n\n",
            Some(("RCL2208", 3, 14)),
        ),
        (
            "param n: string\n\nsh (\"echo $n\")\n",
            Some(("RCL2208", 3, 12)),
        ),
        (
            "param n: string\n\nsh:\n    script: trim(\"x\") + \"$(len([1]))$n\"\n",
            Some(("RCL2208", 4, 38)),
        ),
        (
            "template t:\n    text: \"echo\"\n\nsh render(t)\n",
            Some(("RCL2208", 4, 4)),
        ),
        (
            "param n: string\n\nsh \"cat <<EOF $n\"\n",
            Some(("RCL2503", 3, 15)),
        ),
        (
            "param n: string\n\nsh \"echo \\\\$n\"\n",
            Some(("RCL2503", 3, 12)),
        ),
        (
            "param n: string\n\nsh:\n    script: f|\n        cat <<EOF\n        $n\n        EOF\n",
            Some(("RCL2503", 6, 9)),
        ),
        // The values of a literal are checked too, and the first error wins.
        (
            "param n: list[int]\nparam m: string\n\nsh \"echo $n <<EOF $m\"\n",
            Some(("RCL2301", 4, 11)),
        ),
    ] {
        let got = check_all(source).map_err(|errors| {
            let d = &errors[0];
            (d.code.to_string(), d.position.line, d.position.column)
        });
        match expected {
            None => assert!(got.is_ok(), "{source}: {got:?}"),
            Some((code, line, column)) => assert_eq!(
                got.unwrap_err(),
                (code.to_owned(), line, column),
                "{source}"
            ),
        }
    }
}

/// language.md, section 4.11: an integer literal next to `in` gets the type
/// of the elements, also when they are literals.
#[test]
fn an_integer_literal_gets_the_element_type_of_a_literal_list() {
    for source in [
        "output: 1 in [1.0]\n",
        "output: 1 not in [1.5, 2]\n",
        "param x: float\noutput: 1 in [x]\n",
        "output: 1.0 in [1, 2]\n",
        "output: 1 in []\n",
    ] {
        let plan = check_all(source).unwrap_or_else(|d| panic!("{source:?}: {d:?}"));
        assert_eq!(plan.scenario.output.unwrap().ty, Type::Bool, "{source}");
    }
    // Another element gets the type of the literal, and does not fit it.
    for (source, code, column) in [
        ("output: 1 in [\"a\"]\n", "RCL2301", 15),
        ("output: 1 in [2, \"a\"]\n", "RCL2301", 18),
        ("output: 1 in [null]\n", "RCL2304", 15),
        ("output: 1 in [[]]\n", "RCL2301", 15),
    ] {
        let errors = check_all(source).unwrap_err();
        assert_eq!(errors.len(), 1, "{source}");
        assert_eq!(errors[0].code.to_string(), code, "{source}");
        assert_eq!(errors[0].position.column, column, "{source}");
    }
}

#[test]
fn a_typed_literal_and_a_typed_block_give_the_same_plan() {
    let types = "type Disk:\n    size: int = 1\ntype Server:\n    host: string\n    port: int = 80\n    disk?: Disk\nparam host = \"a\"\n";
    for (literal, block) in [
        (
            "values: a: Server {port: 81, host}\noutput: a\n",
            "values:\n    a: Server:\n        port: 81\n        host\noutput: a\n",
        ),
        (
            "output: Server {host: \"b\", disk: Disk {}}\n",
            "output: Server:\n    host: \"b\"\n    disk: Disk {}\n",
        ),
        (
            "output: list[Server] = [Server {host}, Server {host: \"b\"}]\n",
            "output: list[Server]:\n    - host: host\n    - host: \"b\"\n",
        ),
    ] {
        let plan = |source: &str| {
            let source = format!("{types}{source}");
            without_positions(&check_all(&source).unwrap_or_else(|e| panic!("{source}: {e:?}")))
        };
        assert_eq!(plan(literal), plan(block), "{literal}");
    }
}

#[test]
fn a_type_takes_the_form_that_builds_its_values() {
    for (source, message) in [
        ("output: list[int] {a: 1}\n", "not list[int]"),
        ("output: map[int]? {a: 1}\n", "not map[int]?"),
        ("output: list[int]:\n    a: 1\n", "a block of elements"),
        ("output: map[int]:\n    - 1\n", "a list type, not map[int]"),
        ("output: T?:\n    a: 1\n", "not T?"),
        (
            "param t: T\noutput: map[int]:\n    forward t\n",
            "a record type",
        ),
        ("output: T\n", "is T {}"),
        // A generic type needs its type arguments before the braces.
        ("output: Box\n", "is Box[...] {}"),
    ] {
        let source = format!("type T:\n    a: int\ntype Box[V]:\n    v?: V\n{source}");
        let errors = check_all(&source).unwrap_err();
        assert!(errors[0].message.contains(message), "{source}: {errors:?}");
    }
}

/// The message gives the list with `never` as the reason only where one
/// stands before the step or around it.
#[test]
fn a_read_of_a_step_on_request_gives_the_reason() {
    let gate = "a list of tags before it or around it holds never";
    let inside = "everything that it holds is on request";
    for (source, message) in [
        (
            "@tags(never, debug)\nexec [\"a\"] as x\n\nmessage x.stdout\n",
            gate,
        ),
        (
            "@tags(never, debug)\ngroup \"G\" as x:\n    steps:\n        values:\n            a: \"a\"\n    output: a\n\nmessage x.output\n",
            gate,
        ),
        (
            "group \"G\" as x:\n    steps:\n        @tags(never, debug)\n        message \"a\"\n    output: \"a\"\n\nmessage x.output\n",
            inside,
        ),
    ] {
        let errors = check_all(source).unwrap_err();
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        assert_eq!(errors[0].code, rcl_diag::Code::UnselectedRead, "{source}");
        assert!(errors[0].message.contains(message), "{source}: {errors:?}");
    }
    // No operation in the group, and no list before it.
    let source = "group \"G\" as x:\n    steps:\n        values:\n            a: \"a\"\n    output: a\n\n\
                  message x.output\n\n@tags(never, wipe)\nmessage \"wipe\"\n";
    check_all(source).unwrap_or_else(|e| panic!("{source}: {e:?}"));
}
