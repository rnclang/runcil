//! A small writer of LLVM IR text: constants for text, tables of words, and
//! functions with temporary values on their stack.

use std::collections::BTreeMap;
use std::fmt::Write as _;

/// The size of a value of the runtime in words: a tag and a payload
/// (docs/abi.md of rnclang/runtime, "Rules"). `abi.json` does not give it,
/// because it changes only with the number of the interface.
pub const VALUE: &str = "[2 x i64]";

/// The type of an element of the positions of `rcl_map_new`: a position
/// index of 32 bits (docs/abi.md, "Exported functions"). `abi.json` gives
/// only `ptr` for the array.
pub const POSITION: &str = "i32";

/// A word of a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Word {
    /// The address of a symbol, without `@`.
    Ptr(String),
    /// The address of a row of a table: the symbol of the table, the number
    /// of words of a row and the index of the row.
    Row(String, usize, u64),
    /// No address.
    Null,
    /// An unsigned integer.
    Int(u64),
}

impl Word {
    /// The LLVM type and the value.
    pub fn typed(&self) -> (&'static str, String) {
        match self {
            Word::Ptr(name) => ("ptr", format!("@{name}")),
            Word::Row(table, _, 0) => ("ptr", format!("@{table}")),
            Word::Row(table, words, index) => (
                "ptr",
                format!("getelementptr inbounds ([{words} x i64], ptr @{table}, i64 {index})"),
            ),
            Word::Null => ("ptr", "null".to_owned()),
            Word::Int(n) => ("i64", n.to_string()),
        }
    }
}

/// The literal data of a module. Equal byte sequences share one constant.
#[derive(Default)]
pub struct Strings {
    by_text: BTreeMap<Vec<u8>, usize>,
    order: Vec<Vec<u8>>,
}

impl Strings {
    /// The symbol of a constant that holds `text`.
    pub fn get(&mut self, text: &str) -> String {
        self.bytes(text.as_bytes())
    }

    /// The symbol of a constant with no encoding requirement.
    pub fn bytes(&mut self, text: &[u8]) -> String {
        let n = self.order.len();
        let n = *self.by_text.entry(text.to_owned()).or_insert_with(|| {
            self.order.push(text.to_owned());
            n
        });
        format!("s.{n}")
    }

    /// The definitions of the constants.
    pub fn write(&self, out: &mut String) {
        for (n, text) in self.order.iter().enumerate() {
            let _ = write!(
                out,
                "@s.{n} = private unnamed_addr constant [{} x i8] c\"",
                text.len()
            );
            escape(text, out);
            out.push_str("\"\n");
        }
    }
}

/// The bytes of a constant as LLVM writes them in `c"..."`.
pub(crate) fn escape(bytes: &[u8], out: &mut String) {
    for &b in bytes {
        if (0x20..0x7f).contains(&b) && b != b'"' && b != b'\\' {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "\\{b:02X}");
        }
    }
}

/// An operand of a call with its type.
pub struct Arg {
    /// The LLVM type.
    pub ty: String,
    /// The value, such as `%t.3`, `@s.0` or `42`.
    pub value: String,
}

/// The body of a function of an expression, `i32 (ptr %ctx, ptr %frame,
/// ptr %out)` (docs/abi.md, "Functions of the module").
pub struct Body {
    code: String,
    temps: usize,
    next: usize,
}

impl Body {
    pub fn new() -> Body {
        Body {
            code: String::new(),
            temps: 0,
            next: 0,
        }
    }

    /// A new local name.
    pub fn name(&mut self, prefix: &str) -> String {
        self.next += 1;
        format!("%{prefix}.{}", self.next)
    }

    /// Reserves `count` adjacent slots for temporary values and gives the
    /// index of the first.
    pub fn reserve(&mut self, count: usize) -> usize {
        let first = self.temps;
        self.temps += count;
        first
    }

    /// A pointer to the slot `index`.
    pub fn slot(&mut self, index: usize) -> String {
        let name = self.name("p");
        let _ = writeln!(
            self.code,
            "  {name} = getelementptr inbounds {VALUE}, ptr %t, i64 {index}"
        );
        name
    }

    /// Appends a line of code.
    pub fn line(&mut self, text: &str) {
        self.code.push_str("  ");
        self.code.push_str(text);
        self.code.push('\n');
    }

    /// Starts a block.
    pub fn block(&mut self, label: &str) {
        let _ = writeln!(self.code, "{}:", &label[1..]);
    }

    /// A call. It gives the name of the result, if the function has one.
    pub fn call(&mut self, result: &str, function: &str, args: &[Arg]) -> Option<String> {
        let args = args
            .iter()
            .map(|a| format!("{} {}", a.ty, a.value))
            .collect::<Vec<_>>()
            .join(", ");
        if result == "void" {
            self.line(&format!("call void @{function}({args})"));
            None
        } else {
            let name = self.name("v");
            self.line(&format!("{name} = call {result} @{function}({args})"));
            Some(name)
        }
    }

    /// Jumps to the exit with `status` unless it is 0.
    pub fn check(&mut self, status: &str) {
        let ok = self.name("ok");
        let failed = self.name("fail");
        let next = self.name("next");
        self.line(&format!("{ok} = icmp eq i32 {status}, 0"));
        self.line(&format!("br i1 {ok}, label {next}, label {failed}"));
        self.block(&failed);
        self.line(&format!("store i32 {status}, ptr %status, align 4"));
        self.line("br label %exit");
        self.block(&next);
    }

    /// `main` with this body. It returns `status`.
    pub fn finish_main(self, status: &str) -> String {
        self.finish_plain("i32 @main(i32 %argc, ptr %argv)", &format!("i32 {status}"))
    }

    /// A function with the head `head` and this body, which returns `result`.
    pub fn finish_plain(self, head: &str, result: &str) -> String {
        format!(
            "define {head} {{\nentry:\n{}  ret {result}\n}}\n",
            self.code
        )
    }

    /// The function `name` with this body, its slots, and its one exit
    /// block that drops them.
    pub fn finish(self, name: &str, drop: &str) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "define internal i32 @{name}(ptr %ctx, ptr %frame, ptr %out) {{"
        );
        out.push_str("entry:\n");
        out.push_str("  %status = alloca i32, align 4\n");
        out.push_str("  store i32 0, ptr %status, align 4\n");
        if self.temps > 0 {
            let _ = writeln!(
                out,
                "  %t = alloca [{} x {VALUE}], align 8\n  store [{} x {VALUE}] zeroinitializer, ptr %t, align 8",
                self.temps, self.temps
            );
        }
        out.push_str(&self.code);
        out.push_str("  br label %exit\nexit:\n");
        for i in 0..self.temps {
            let _ = writeln!(
                out,
                "  %d.{i} = getelementptr inbounds {VALUE}, ptr %t, i64 {i}\n  call void @{drop}(ptr %d.{i})"
            );
        }
        out.push_str("  %r = load i32, ptr %status, align 4\n  ret i32 %r\n}\n");
        out
    }
}
