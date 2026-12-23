//! Random well-typed expressions (design/plan.md of the specification,
//! issue 24 of runcil). Every expression is a scenario of one program. The
//! kind of each result must be the type that the checker gave it.

use rcl_plan::{Plan, Type};
use serde_json::{Value, json};

use super::program::{Checked, Programs, Source, error, value};

/// The declarations of every scenario. An expression reads them, so most of
/// it is no constant and stays in the program.
const DECLARATIONS: &str = r#"type Server:
    name: string
    port: int = 80
    weight: float?
    tag?: string

param flag: bool
param count: int
param ratio: float
param label: string
param note: string?
param wait: duration
param start: datetime
param data: bytes
param names: list[string]
param counts: list[int]
param ports: map[int]
param server: Server

"#;

/// The arguments of every scenario.
fn args() -> Value {
    json!({
        "flag": true,
        "count": 7,
        "ratio": {"$float": "2.5"},
        "label": "web-01, web-02",
        "note": null,
        "wait": {"$duration": "1m30s"},
        "start": {"$datetime": "2026-03-01T12:00:00Z"},
        "data": {"$bytes": "AAH/"},
        "names": ["web", "db", "web", ""],
        "counts": [3, -1, 7],
        "ports": {"$map": {"db": 5432, "web": 80}},
        "server": {"name": "web01", "weight": null},
    })
}

/// The types that the generator writes expressions of.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Bool,
    Int,
    Float,
    String,
    Duration,
    Datetime,
    Bytes,
    Strings,
    Ints,
    IntMap,
    Record,
}

const KINDS: [Kind; 11] = [
    Kind::Bool,
    Kind::Int,
    Kind::Float,
    Kind::String,
    Kind::Duration,
    Kind::Datetime,
    Kind::Bytes,
    Kind::Strings,
    Kind::Ints,
    Kind::IntMap,
    Kind::Record,
];

/// A generator of expressions. One seed gives one sequence.
pub struct Generator {
    state: u64,
    /// The names of the comprehensions around the place of the expression,
    /// with their kinds.
    names: Vec<(String, Kind)>,
    /// Names are unique, because no name hides another.
    count: u32,
}

impl Generator {
    pub fn new(seed: u64) -> Self {
        Self {
            state: seed,
            names: Vec::new(),
            count: 0,
        }
    }

    /// A number below `limit`, from SplitMix64.
    pub fn below(&mut self, limit: usize) -> usize {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % limit as u64) as usize
    }

    /// The next scenario.
    fn scenario(&mut self) -> String {
        self.count = 0;
        let kind = KINDS[self.below(KINDS.len())];
        format!("{DECLARATIONS}output: {}\n", self.expr(kind, 4))
    }

    /// An expression of `kind` with at most `depth` levels of operands.
    fn expr(&mut self, kind: Kind, depth: u32) -> String {
        if depth == 0 || self.below(6) == 0 {
            return self.leaf(kind);
        }
        let d = depth - 1;
        if self.below(6) == 0 {
            let (value, test, other) = (
                self.expr(kind, d),
                self.expr(Kind::Bool, d),
                self.expr(kind, d),
            );
            return format!("({value} if {test} else {other})");
        }
        match kind {
            Kind::Bool => self.bool(d),
            Kind::Int => self.int(d),
            Kind::Float => self.float(d),
            Kind::String => self.string(d),
            Kind::Duration => {
                let (a, b) = (self.expr(kind, d), self.expr(kind, d));
                match self.below(5) {
                    0 => format!("({a} + {b})"),
                    1 => format!("({a} - {b})"),
                    2 => format!("({a} * {})", self.below(9)),
                    3 => format!("({a} / {})", 1 + self.below(9)),
                    _ => format!("(-{a})"),
                }
            }
            Kind::Datetime => {
                let (at, wait) = (self.expr(kind, d), self.expr(Kind::Duration, d));
                if self.below(2) == 0 {
                    format!("({at} + {wait})")
                } else {
                    format!("({at} - {wait})")
                }
            }
            Kind::Bytes => match self.below(3) {
                0 => format!("base64.decode(base64.encode({}))", self.expr(kind, d)),
                1 => format!("hex.decode(hex.encode({}))", self.expr(kind, d)),
                _ => format!("convert[bytes]({})", self.expr(Kind::String, d)),
            },
            Kind::Strings => match self.below(4) {
                0 => format!("split({}, \",\")", self.expr(Kind::String, d)),
                1 => format!("keys({})", self.expr(Kind::IntMap, d)),
                _ => self.list(kind, Kind::String, d),
            },
            Kind::Ints => match self.below(4) {
                0 => format!("values({})", self.expr(Kind::IntMap, d)),
                _ => self.list(kind, Kind::Int, d),
            },
            Kind::IntMap => {
                let (map, keys) = (self.expr(kind, d), self.expr(Kind::Strings, d));
                match self.below(3) {
                    0 => format!("merge({map}, {})", self.expr(kind, d)),
                    1 => format!("pick({map}, {keys})"),
                    _ => format!("omit({map}, {keys})"),
                }
            }
            Kind::Record => {
                let (name, port, weight) = (
                    self.expr(Kind::String, d),
                    self.expr(Kind::Int, d),
                    self.expr(Kind::Float, d),
                );
                format!("{{name: {name}, port: {port}, weight: {weight}}}")
            }
        }
    }

    /// A literal, a parameter or a name of a comprehension.
    fn leaf(&mut self, kind: Kind) -> String {
        let names: Vec<_> = self
            .names
            .iter()
            .filter(|(_, k)| *k == kind)
            .map(|(name, _)| name.clone())
            .collect();
        if !names.is_empty() && self.below(2) == 0 {
            return names[self.below(names.len())].clone();
        }
        let parameter = self.below(3) != 0;
        let n = self.below(20);
        match (kind, parameter) {
            (Kind::Bool, true) => "flag".into(),
            (Kind::Bool, false) => (n < 10).to_string(),
            (Kind::Int, true) => ["count", "server.port"][n % 2].into(),
            (Kind::Int, false) => format!("{n}"),
            (Kind::Float, true) => "ratio".into(),
            (Kind::Float, false) => format!("{n}.25"),
            (Kind::String, true) => ["label", "server.name"][n % 2].into(),
            (Kind::String, false) => format!("\"text {n}\""),
            (Kind::Duration, true) => "wait".into(),
            (Kind::Duration, false) => format!("{}s", n + 1),
            (Kind::Datetime, _) => "start".into(),
            (Kind::Bytes, _) => "data".into(),
            (Kind::Strings, _) => "names".into(),
            (Kind::Ints, _) => "counts".into(),
            (Kind::IntMap, _) => "ports".into(),
            (Kind::Record, _) => "server".into(),
        }
    }

    fn bool(&mut self, d: u32) -> String {
        match self.below(8) {
            0 => format!("(not {})", self.expr(Kind::Bool, d)),
            1 | 2 => {
                let word = ["and", "or"][self.below(2)];
                let (a, b) = (self.expr(Kind::Bool, d), self.expr(Kind::Bool, d));
                format!("({a} {word} {b})")
            }
            3 | 4 => {
                let kind = [Kind::Int, Kind::Float, Kind::Duration, Kind::Datetime][self.below(4)];
                let op = ["==", "!=", "<", "<=", ">", ">="][self.below(6)];
                let (a, b) = (self.expr(kind, d), self.expr(kind, d));
                format!("({a} {op} {b})")
            }
            5 => {
                let (part, kind) = (self.expr(Kind::String, d), Kind::Strings);
                format!("({part} in {})", self.expr(kind, d))
            }
            6 => {
                let function = ["contains", "startsWith", "endsWith"][self.below(3)];
                let (a, b) = (self.expr(Kind::String, d), self.expr(Kind::String, d));
                format!("{function}({a}, {b})")
            }
            _ => ["(note is null)", "(server.tag is missing)"][self.below(2)].into(),
        }
    }

    fn int(&mut self, d: u32) -> String {
        let a = self.expr(Kind::Int, d);
        match self.below(9) {
            0 => format!("({a} + {})", self.expr(Kind::Int, d)),
            1 => format!("({a} - {})", self.expr(Kind::Int, d)),
            2 => format!("({a} * {})", self.below(5)),
            3 => format!("({a} / {})", 1 + self.below(9)),
            4 => format!("({a} % {})", 1 + self.below(9)),
            5 => format!("max({a}, {})", self.expr(Kind::Int, d)),
            6 => format!("(first({}) ?? {a})", self.expr(Kind::Ints, d)),
            7 => {
                let kind = [Kind::String, Kind::Bytes, Kind::Strings, Kind::IntMap][self.below(4)];
                format!("len({})", self.expr(kind, d))
            }
            _ => format!("round({})", self.expr(Kind::Float, d)),
        }
    }

    fn float(&mut self, d: u32) -> String {
        let (a, b) = (self.expr(Kind::Float, d), self.expr(Kind::Float, d));
        match self.below(6) {
            0 => format!("({a} + {b})"),
            1 => format!("({a} - {b})"),
            2 => format!("({a} * {b})"),
            3 => format!("({a} / {}.5)", self.below(9)),
            4 => format!("min({a}, {b})"),
            _ => format!("convert[float]({})", self.expr(Kind::Int, d)),
        }
    }

    fn string(&mut self, d: u32) -> String {
        let a = self.expr(Kind::String, d);
        match self.below(9) {
            0 => format!("({a} + {})", self.expr(Kind::String, d)),
            1 => format!("upper({a})"),
            2 => format!("trim({a})"),
            3 => format!("replace({a}, \"e\", \"3\")"),
            4 => format!("(note ?? {a})"),
            5 => format!("(server.tag ?? {a})"),
            6 => format!("join({}, \"/\")", self.expr(Kind::Strings, d)),
            7 => {
                let kind = KINDS[self.below(KINDS.len())];
                format!("json({})", self.expr(kind, d))
            }
            _ => {
                let kind = [Kind::Int, Kind::Float, Kind::Duration, Kind::Bool][self.below(4)];
                format!("convert[string]({})", self.expr(kind, d))
            }
        }
    }

    /// A list of `kind` with items of `item`.
    fn list(&mut self, kind: Kind, item: Kind, d: u32) -> String {
        match self.below(6) {
            0 => format!("[{}, {}]", self.expr(item, d), self.expr(item, d)),
            1 => format!("concat({}, {})", self.expr(kind, d), self.expr(kind, d)),
            2 => format!("reverse(sort({}))", self.expr(kind, d)),
            3 => format!("unique({})", self.expr(kind, d)),
            4 => format!("take({}, {})", self.expr(kind, d), self.below(4)),
            _ => {
                let (from, source) = [
                    (Kind::String, Kind::Strings),
                    (Kind::Int, Kind::Ints),
                    (Kind::Int, Kind::IntMap),
                ][self.below(3)];
                // The name is not visible in the source.
                let source = self.expr(source, d);
                self.count += 1;
                let name = format!("item{}", self.count);
                self.names.push((name.clone(), from));
                let (value, when) = (self.expr(item, d), self.expr(Kind::Bool, d));
                self.names.pop();
                format!("[{value} for {name} in {source} when {when}]")
            }
        }
    }
}

/// Builds one program of `count` expressions, runs each, and compares the
/// kind of its value with its type. An evaluation can fail, such as on an
/// overflow, but most of them must give a value.
pub fn check(programs: &Programs, seed: u64, count: usize) {
    let host = programs.host();
    let mut generator = Generator::new(seed);
    let mut sources = Vec::new();
    let mut cases: Vec<Checked> = Vec::new();
    while cases.len() < count {
        let source = generator.scenario();
        let case = Source {
            entry: &source,
            ..Source::default()
        };
        match programs.check(&case, &host) {
            Ok(case) => {
                sources.push(source);
                cases.push(case);
            }
            // The checker reports the error of a constant.
            Err(e) if e.starts_with("the check failed: RCL4") => {}
            Err(e) => panic!("{e}\n{source}"),
        }
    }
    let program = programs.build("random", &host, &cases).expect("a program");
    let args = args();
    let mut failed = 0;
    for (index, (source, case)) in sources.iter().zip(&cases).enumerate() {
        let output = program.run(index, &args, &[]).expect("a run");
        if output.status.code() == Some(1) {
            let error = error(&output);
            let code = error.as_ref().map_or("", |(code, _)| code);
            assert!(code.starts_with("RCL4"), "{error:?}\n{source}");
            failed += 1;
            continue;
        }
        let ty = &case.plan.scenario.output.as_ref().expect("an output").ty;
        let got = value(&output).unwrap_or_else(|e| panic!("{e}\n{source}{output:?}"));
        assert!(output.status.success(), "{output:?}\n{source}");
        assert!(
            fits(&case.plan, ty, &got),
            "expected {ty}, got {got}\n{source}"
        );
    }
    println!("random: {count} expressions, {failed} ended with an evaluation error");
    assert!(
        failed * 10 < count,
        "{failed} of {count} evaluations failed"
    );
}

/// Whether `value`, in the notation of values.md, section 16, has the kind
/// of the type `ty` of `plan`.
fn fits(plan: &Plan, ty: &Type, value: &Value) -> bool {
    let marked = |marker: &str| {
        value
            .as_object()
            .is_some_and(|v| v.len() == 1 && v.contains_key(marker))
    };
    match ty {
        Type::Any => true,
        Type::Null => value.is_null(),
        Type::Unknown => false,
        Type::Bool => value.is_boolean(),
        Type::Int => value.is_i64() || marked("$int"),
        Type::Float => marked("$float"),
        Type::String => value.is_string(),
        Type::Duration => marked("$duration"),
        Type::Datetime => marked("$datetime"),
        Type::Bytes => marked("$bytes"),
        Type::Stream => false,
        Type::Nullable(inner) => value.is_null() || fits(plan, inner, value),
        Type::List(item) => value
            .as_array()
            .is_some_and(|items| items.iter().all(|v| fits(plan, item, v))),
        Type::Map(item) => value["$map"]
            .as_object()
            .is_some_and(|entries| entries.values().all(|v| fits(plan, item, v))),
        Type::Record(name) => {
            let (Some(record), Some(fields)) = (plan.record(name), value.as_object()) else {
                return false;
            };
            fields
                .keys()
                .all(|key| record.fields.iter().any(|f| f.name == *key))
                && record.fields.iter().all(|f| match fields.get(&f.name) {
                    Some(value) => fits(plan, &f.ty, value),
                    None => f.optional,
                })
        }
    }
}
