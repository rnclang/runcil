//! The levels that the checker writes and the plan verifies (secrets.md,
//! sections 2 and 3).

use rcl_contract::{Profile, Target};
use rcl_plan::Plan;
use rcl_project::{Limits, Project};
use serde_json::Value;

/// A scenario with every way in which an expression or a name gets a level.
const MAIN: &str = r#"import "./login.rcl"

param who = "admin"

secret token: string
secret key: bytes

sessions:
    root: sudo:
        password: "$token!"

handler restarted:
    exec "restart":
        stdin: key

values:
    header: "Bearer $token"
    shown: expose(token)
    long: len(token) > 8

exec ["tool", shown, "-u", who] as made:
    each: word in [header, who]
    when: word != ""
    env:
        WORD: word
    policy:
        failedWhen: contains(result.stdout, "denied")
    output: trim(result.stdout)
    notify: restarted
    always:
        exec "tee log":
            stdin: result.stdout if result.stdout has value else ""

values:
    lines: [trim(one.stdout) for one in made.iterations when one.stdout has value]
    first: made.iterations[0].stdout if made.iterations[0].stdout has value else ""
    items: made.items

exec "tee", stdin: join(lines, "\n") + first + join(items, "")

exec "tee" as again:
    each: one in made.iterations
    stdin: one.output if one.output has value else ""

group "Sign in" as session:
    steps:
        login as reply:
            using:
                password: token
        exec "tee", stdin: reply.output
    output: reply.output

match long as size:
    true:
        output: token
    else:
        output: who

root.exec "tee", stdin: session.output + size.output
"#;

const LOGIN: &str = r#"secret password: string

exec "login" as reply, stdin: password

output: "ticket: " + reply.stdout
"#;

fn plan(entry: &str, login: &str) -> Plan {
    let files = [("login.rcl".to_owned(), login.to_owned())];
    let target = Target::new("linux", "amd64").unwrap();
    let project = Project::memory(entry, &files, &target, Limits::default()).unwrap();
    let contracts = rcl_contract::spec();
    project
        .check(&contracts, &Profile::all(&contracts))
        .unwrap_or_else(|errors| panic!("{errors:#?}"))
        .plan
}

/// The paths of every level in `value` that is not public.
fn levels(value: &Value, path: &str, out: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            for (name, value) in fields {
                if name == "level" && value != "public" {
                    out.push(path.to_owned());
                }
                levels(value, &format!("{path}/{name}"), out);
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                levels(item, &format!("{path}/{index}"), out);
            }
        }
        _ => {}
    }
}

#[test]
fn a_plan_with_a_level_that_is_too_low_is_refused() {
    let plan = plan(MAIN, LOGIN);
    plan.validate().unwrap();
    let json: Value = serde_json::from_str(&plan.to_json()).unwrap();
    let mut places = Vec::new();
    levels(&json, "", &mut places);
    assert!(places.len() > 80, "only {} levels", places.len());
    for place in &places {
        let mut changed = json.clone();
        let node = changed.pointer_mut(place).unwrap();
        // A missing level of an expression is the level public.
        if node.get("presence").is_some() {
            node["level"] = "public".into();
        } else {
            node.as_object_mut().unwrap().remove("level");
        }
        let text = node.to_string();
        let error =
            Plan::from_json(&changed.to_string()).expect_err(&format!("{place} is public: {text}"));
        assert!(
            error.0.contains("level") || error.0.contains("not public"),
            "{place}: {error}"
        );
    }
}

#[test]
fn a_secret_value_reaches_no_public_place_of_a_plan() {
    // The checker reports each of these. A plan that it did not check has
    // to be refused too.
    for (what, entry) in [
        ("the output of the entry", "output: \"not public\"\n"),
        (
            "a parameter of a module",
            "import \"./login.rcl\"\n\nlogin name: \"not public\"\n",
        ),
        ("a default", "param x = \"not public\"\n"),
    ] {
        let login = "param name: string\n\nmessage name\n";
        let mut json: Value = serde_json::from_str(&plan(entry, login).to_json()).unwrap();
        let mut found = 0;
        raise(&mut json, &mut found);
        assert_eq!(found, 1, "{what}");
        let error = Plan::from_json(&json.to_string()).expect_err(what);
        assert!(error.0.contains("not public"), "{what}: {error}");
    }
}

/// Gives every string "not public" the level sensitive.
fn raise(value: &mut Value, found: &mut usize) {
    match value {
        Value::Object(fields) => {
            if fields.get("value").is_some_and(|v| v == "not public") {
                *found += 1;
                fields.insert("level".to_owned(), "sensitive".into());
            }
            fields.values_mut().for_each(|v| raise(v, found));
        }
        Value::Array(items) => items.iter_mut().for_each(|v| raise(v, found)),
        _ => {}
    }
}

#[test]
fn a_step_marks_an_output_that_is_not_public() {
    let mut json: Value = serde_json::from_str(&plan(MAIN, LOGIN).to_json()).unwrap();
    let steps = json["scenario"]["steps"].as_array_mut().unwrap();
    let made = steps
        .iter_mut()
        .find(|step| step["sensitive"].as_array().is_some_and(|f| f.len() > 3))
        .unwrap();
    let fields = made["sensitive"].as_array_mut().unwrap();
    fields.retain(|name| name != "output");
    let error = Plan::from_json(&json.to_string()).unwrap_err();
    assert!(error.0.contains("does not mark it"), "{error}");
}

/// `sensitive: true` on an operation without an output names `output` in the
/// plan only to hide its diff, so its result is public.
#[test]
fn a_sensitive_operation_without_an_output_has_a_public_result() {
    let entry = "file \"/etc/app.conf\" as written:\n    content: \"a\"\n    sensitive: true\n    \
                 policy.allowFail: true\n\noutput: written.error != null\n";
    let plan = plan(entry, LOGIN);
    let Some(rcl_plan::Step::Operation(op)) = plan.scenario.steps.first() else {
        panic!("the first step is an operation");
    };
    assert_eq!(op.sensitive, ["output"]);
    plan.validate().unwrap();
}
