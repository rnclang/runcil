//! External bodies use the declaring template's scope and source locations.

use rcl_contract::Profile;
use rcl_project::{Limits, Project};

fn check(
    entry: &str,
    files: &[(&str, &str)],
) -> Result<rcl_check::Checked, Vec<rcl_diag::Diagnostic>> {
    let others: Vec<_> = files
        .iter()
        .map(|(name, body)| (name.to_string(), body.to_string()))
        .collect();
    let project = Project::memory(entry, &others, &linux(), Limits::default()).unwrap();
    let contracts = rcl_contract::spec();
    project.check(&contracts, &Profile::all(&contracts))
}

#[test]
fn one_file_can_serve_two_templates_with_distinct_parameters() {
    let source = r#"template a:
    param name: string
    source: "./shared.rclt"

template b:
    param name: string
    source: "./shared.rclt"

test "first":
    template: a
    input:
        name: "Ada"
    expect: "Hello Ada!"

test "second":
    template: b
    input:
        name: "Bob"
    expect: "Hello Bob!"

output: render(a, "Ada") + render(b, "Bob")
"#;
    let plan = check(source, &[("shared.rclt", "Hello $name!\n")])
        .unwrap()
        .plan;
    plan.validate().unwrap();
    assert_eq!(
        plan.files.iter().map(AsRef::as_ref).collect::<Vec<&str>>(),
        ["main.rcl", "shared.rclt"]
    );
    assert_eq!(plan.templates.len(), 2);
    assert_eq!(plan.templates[0].id.file.as_ref(), "main.rcl");
    assert_eq!(plan.templates[0].body.at.file.as_ref(), "shared.rclt");
}

/// A record literal has the fields that it writes, wherever another literal
/// stands at the same offset.
#[test]
fn record_literals_at_one_offset_of_several_files_keep_their_fields() {
    let two = "template one:\n    param x: int\n    source: \"./a.rclt\"\n\ntemplate two:\n    param x: string\n    source: \"./b.rclt\"\n\noutput: render(one, x: 1) + render(two, x: \"s\")\n";
    let same = two.replace("b.rclt", "a.rclt");
    // The default of a field of an imported generic type belongs to the file
    // of its module.
    let lib = "type G[T]:\n    t: T\n    x: int = {a: 1}.a\n";
    let generic = "import \"./lib.rcl\"\nparam g: lib.G[int]\noutput: {b: g.x}\n";
    let pad = generic.find("{b:").unwrap() - lib.find("{a:").unwrap();
    let lib = format!("#{}\n{lib}", " ".repeat(pad - 2));
    assert_eq!(generic.find("{b:"), lib.find("{a:"));
    // Each row: the entry, a file, and the fields of the anonymous records.
    let rows: [(&str, &str, &str, &[&str]); 3] = [
        (two, "b.rclt", "$(json({b: x}))", &["a: int", "b: string"]),
        (&same, "b.rclt", "", &["a: int", "a: string"]),
        (generic, "lib.rcl", &lib, &["a: int", "b: int"]),
    ];
    for (entry, name, text, expected) in rows {
        let plan = check(entry, &[("a.rclt", "$(json({a: x}))"), (name, text)])
            .unwrap()
            .plan;
        plan.validate().unwrap();
        let mut fields: Vec<_> = plan
            .types
            .iter()
            .filter(|ty| ty.name.starts_with("record."))
            .flat_map(|ty| &ty.fields)
            .map(|f| format!("{}: {}", f.name, f.ty))
            .collect();
        fields.sort();
        assert_eq!(fields, expected, "{entry}");
    }
}

#[test]
fn shared_body_keeps_distinct_inferred_record_layouts() {
    let source = r#"type IntLeft:
    x: int
    y?: int
type IntRight:
    y: int
    x?: int
type StringLeft:
    x: string
    y?: string
type StringRight:
    y: string
    x?: string

template numbers:
    param left: IntLeft
    param right: IntRight
    source: "./shared.rclt"

template words:
    param left: StringLeft
    param right: StringRight
    source: "./shared.rclt"
"#;
    let plan = check(source, &[("shared.rclt", "$(json([left, right]))")])
        .unwrap()
        .plan;
    plan.validate().unwrap();
    let inferred: Vec<_> = plan
        .types
        .iter()
        .filter(|record| record.name.starts_with("record.common."))
        .collect();
    assert_eq!(inferred.len(), 2);
    assert_ne!(inferred[0].name, inferred[1].name);
    assert_ne!(inferred[0].fields[0].ty, inferred[1].fields[0].ty);
}

#[test]
fn a_source_template_must_return_string() {
    let source = "template a returns int:\n    source: \"./body.rclt\"\n";
    let errors = check(source, &[("body.rclt", "1")]).unwrap_err();
    assert_eq!(errors[0].code.to_string(), "RCL2301");
    assert_eq!(
        (errors[0].position.line, errors[0].position.column),
        (1, 20)
    );
}

#[test]
fn file_diagnostics_have_file_positions() {
    let source = "template a:\n    source: \"./body.rclt\"\n";
    for (body, code, line, col) in [
        ("ok\n$who", "RCL2001", 2, 2),
        ("ok\n$5", "RCL1005", 2, 1),
        ("\u{feff}ok", "RCL1007", 1, 1),
    ] {
        let errors = check(source, &[("body.rclt", body)]).unwrap_err();
        let d = &errors[0];
        assert_eq!(d.code.to_string(), code);
        assert_eq!(d.position.file.as_ref(), "body.rclt");
        assert_eq!((d.position.line, d.position.column), (line, col));
    }
}

#[test]
fn generic_records_keep_module_spans_inside_external_templates() {
    let source = r#"# Keep the default beyond the end of the external template.
type Box[T]:
    value: T = 1
template boxLabel:
    source: "./label.rclt"
output: render(boxLabel)
"#;
    let body = r#"$(json.decode[Box[int]]("{}").value)"#;
    let plan = check(source, &[("label.rclt", body)]).unwrap().plan;
    plan.validate().unwrap();
    assert_eq!(plan.templates[0].body.at.file.as_ref(), "label.rclt");
    let invalid = body.replace("[int]", "[bool]");
    let errors = check(source, &[("label.rclt", &invalid)]).unwrap_err();
    let d = &errors[0];
    assert_eq!(d.position.file.as_ref(), "main.rcl");
    assert_eq!(d.code.to_string(), "RCL2301");
    assert_eq!((d.position.line, d.position.column), (3, 16));
    let unknown = format!("{body}\n$missingName");
    let errors = check(source, &[("label.rclt", &unknown)]).unwrap_err();
    assert_eq!(errors[0].position.file.as_ref(), "label.rclt");
    assert_eq!(errors[0].code.to_string(), "RCL2001");
}

/// An insertion beside other text takes one line only. A default of another
/// file that stands at the offset of the insertion takes every text.
#[test]
fn a_default_at_the_offset_of_an_insertion_can_have_lines() {
    let source = r#"type Box[T]:
    value: T
    note: string = "a\nb"
template label:
    param nameab: string
    source: "./label.rclt"
output: render(label, "x")
"#;
    let start = source.find(r#""a\nb""#).unwrap();
    let body = format!(
        "{}$(nameab) $(json.decode[Box[int]](\"{{}}\").value)",
        "x".repeat(start - 2)
    );
    assert_eq!(body.find("nameab"), Some(start));
    let plan = check(source, &[("label.rclt", &body)]).unwrap().plan;
    plan.validate().unwrap();
    let text = serde_json::to_string(&plan.templates[0].body).unwrap();
    assert_eq!(text.matches(r#""kind":"line""#).count(), 1, "{text}");
}

#[test]
fn an_external_file_is_protected_as_a_build_input() {
    let source = "template a:\n    source: \"./body.rclt\"\noutput: render(a)\n";
    let plan = check(source, &[("body.rclt", "Ready")]).unwrap().plan;
    assert!(plan.files.iter().any(|file| file.as_ref() == "body.rclt"));
}

fn linux() -> rcl_contract::Target {
    rcl_contract::Target::new("linux", "amd64").unwrap()
}
