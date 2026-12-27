//! Compare parser output before and after formatting, including numeric
//! literals whose spelling only exists in the source. Shared with cargo-fuzz.

use rcl_diag::Span;
use rcl_syntax::Parsed;
use rcl_syntax::ast::*;
use rcl_syntax::token::Block;

pub fn structure(parsed: Parsed) -> (File, Vec<String>) {
    let mut file = parsed.file;
    let mut source = Source {
        text: parsed.source.text(),
        numbers: Vec::new(),
    };
    file.normalize(&mut source);
    (file, source.numbers)
}

struct Source<'a> {
    text: &'a str,
    numbers: Vec<String>,
}

trait Normalize {
    fn normalize(&mut self, source: &mut Source<'_>);
}

impl Normalize for Span {
    fn normalize(&mut self, _: &mut Source<'_>) {
        *self = Self::new(0, 0);
    }
}

impl<T: Normalize> Normalize for Box<T> {
    fn normalize(&mut self, source: &mut Source<'_>) {
        self.as_mut().normalize(source);
    }
}

impl<T: Normalize> Normalize for Option<T> {
    fn normalize(&mut self, source: &mut Source<'_>) {
        if let Some(value) = self {
            value.normalize(source);
        }
    }
}

impl<T: Normalize> Normalize for Vec<T> {
    fn normalize(&mut self, source: &mut Source<'_>) {
        for value in self {
            value.normalize(source);
        }
    }
}

impl Normalize for (Span, Expr) {
    fn normalize(&mut self, source: &mut Source<'_>) {
        self.0.normalize(source);
        self.1.normalize(source);
    }
}

// Exhaustive destructuring makes an AST addition a compile error until
// the comparison accounts for it. Keep semantic flags like nullability.
macro_rules! records {
    ($($ty:ident { $($field:ident),+ $(; keep $($keep:ident),+)? $(; layout $($layout:ident),+)? })+) => {
        $(impl Normalize for $ty {
            fn normalize(&mut self, source: &mut Source<'_>) {
                let Self { $($field,)+ $($($keep: _,)+)? $($($layout,)+)? } = self;
                $($field.normalize(source);)+
                $($(*$layout = false;)+)?
            }
        })+
    };
}

records! {
    File { annotations, declarations, items, output, span }
    Annotation { at, name, args, selector, payload, span; keep kind }
    Selector { parts, span }
    Symbols { symbols, span }
    Symbol { span; keep name }
    Prefix { at, key, property }
    Operation { annotations, name, header, body, span }
    Params { annotations, entries }
    Ident { span; keep name }
    TypeRef { name_span, args, span; keep name, nullable }
    Param { annotations, group, primary, marker, name, ty, default, span }
    Marker { span; keep kind }
    Session { annotations, header, name, ty, settings }
    On { key, value }
    Secret { annotations, name, ty, span }
    Record { annotations, header, name, formals, members }
    RecordField { name, optional, ty, default, span }
    Embed { ty, span }
    Import { annotations, path, alias, span; keep default_alias }
    Defaults { annotations, header, operations, entries; layout line }
    EmbeddedFile { path, args, span; keep bytes }
    Template { annotations, header, name, result, parts, body }
    NamedValue { key, value }
    Section { header, name, parts, text }
    Test { annotations, header, name, key, target, input, expect }
    Group { annotations, prefixes, title, alias, header, parts, span }
    Handler { annotations, name, body }
    Suite { header, items, span }
    Values { bindings, span; layout line }
    Binding { annotations, name, value, span }
    MatchStep { annotations, subject, alias, header, cases, span }
    MatchValue { subject, arms, span }
    Arm { head, value }
    Case { head, items, output, span; layout line }
    CaseHead { patterns, span }
    Pattern { minus, literal }
    Each { key, names, items }
    Output { annotations, key, ty, value, span; keep fields }
    Elements { items, span }
    Element { annotations, value }
    Fields { forward, fields, span; layout line, dotted }
    Forward { source, names, brackets, span; keep except }
    Field { key, value, span }
    CallArg { name, value }
    Call { path, types, args, parens, span }
    Stage { pipe, call; layout new_line }
    Collect { marker, each, when, key, item, span; keep comprehension }
    Str { pieces, block, span; keep raw }
    Block { marker, comment, lines }
}

macro_rules! variants {
    ($($ty:ident { $($kind:ident($($field:ident),+)),+ $(,)? })+) => {
        $(impl Normalize for $ty {
            fn normalize(&mut self, source: &mut Source<'_>) {
                match self {
                    $(Self::$kind($($field),+) => { $($field.normalize(source);)+ })+
                }
            }
        })+
    };
}

variants! {
    Decl {
        Import(i), Params(p), Session(s), Sessions(header, entries), Secret(s), Record(r),
        Defaults(d), Template(t), Handler(h), Test(t), Operation(o)
    }
    ParamEntry { Named(p), Embed(head, e) }
    Member { Field(f), Embed(e) }
    TemplatePart { Param(p), Values(v), Section(s) }
    SectionPart { Each(e), When(k, v), Separator(k, v) }
    Item { Values(v), Invoke(i), Group(g), Match(m) }
    GroupPart {
        Property(p), Defaults(d), Values(v), Handler(h), Sessions(header, entries), On(o),
        Steps(s)
    }
    Key { Name(n), Str(s) }
}

impl Normalize for ArgValue {
    fn normalize(&mut self, source: &mut Source<'_>) {
        // Braces over several lines become a block (format.md, section
        // 9.13), which is a value of its own in an argument.
        if let Self::Expr(Expr::Record(fields)) = self {
            *self = Self::Fields((**fields).clone());
        }
        match self {
            Self::Expr(expr) => expr.normalize(source),
            Self::Fields(fields) => fields.normalize(source),
        }
    }
}

impl Normalize for Invoke {
    fn normalize(&mut self, source: &mut Source<'_>) {
        let Self {
            annotations,
            prefixes,
            head,
            primary,
            alias,
            header_guard: _,
            props,
            line,
            span,
        } = self;
        *line = false;
        annotations.normalize(source);
        prefixes.normalize(source);
        head.normalize(source);
        primary.normalize(source);
        alias.normalize(source);
        props.normalize(source);
        span.normalize(source);
    }
}

impl Normalize for Construct {
    fn normalize(&mut self, source: &mut Source<'_>) {
        self.ty.normalize(source);
        // Braces over several lines become a block, which builds the same
        // value (format.md, section 9.13).
        let body = std::mem::replace(
            &mut self.body,
            Body::Elements(Elements {
                items: Vec::new(),
                span: Span::new(0, 0),
            }),
        );
        self.body = match body {
            Body::Braces(mut fields) | Body::Fields(mut fields) => {
                fields.normalize(source);
                Body::Fields(fields)
            }
            Body::Elements(mut block) => {
                block.normalize(source);
                Body::Elements(block)
            }
        };
    }
}

impl Normalize for Property {
    fn normalize(&mut self, source: &mut Source<'_>) {
        match self {
            Self::Hook { kind: _, body } => body.normalize(source),
            Self::Each(each) => each.normalize(source),
            Self::Limit { name, value } => {
                name.normalize(source);
                value.normalize(source);
            }
            Self::Notify {
                key,
                names,
                bracketed: _,
                span,
            } => {
                key.normalize(source);
                names.normalize(source);
                span.normalize(source);
            }
            Self::DeferHandlers {
                key,
                value: _,
                span,
            } => {
                key.normalize(source);
                span.normalize(source);
            }
            Self::Fields {
                name,
                braces,
                fields,
            } => {
                *braces = false;
                name.normalize(source);
                fields.normalize(source);
            }
            Self::When { key, value }
            | Self::Title { key, value }
            | Self::Sensitive { key, value } => {
                key.normalize(source);
                value.normalize(source);
            }
            Self::Output(output) => output.normalize(source),
            Self::Forward(forward) => forward.normalize(source),
            Self::Arg { name, value } => {
                name.normalize(source);
                value.normalize(source);
            }
        }
    }
}

impl Normalize for Piece {
    fn normalize(&mut self, source: &mut Source<'_>) {
        match self {
            Self::Text { text: _, span } | Self::Escape { ch: _, span } => span.normalize(source),
            Self::Name(name) => name.normalize(source),
            Self::Fragments {
                expr,
                span,
                indent: _,
                line_feed: _,
            }
            | Self::Insert { expr, span } => {
                expr.normalize(source);
                span.normalize(source);
            }
        }
    }
}

impl Normalize for Expr {
    fn normalize(&mut self, source: &mut Source<'_>) {
        if let Self::Record(fields) = self {
            *self = Self::Fields(fields.clone());
        }
        match self {
            Self::Int(span) | Self::Float(span) | Self::Duration(span) => {
                source
                    .numbers
                    .push(source.text[span.start as usize..span.end as usize].to_owned());
                span.normalize(source);
            }
            Self::Str(s) => s.normalize(source),
            Self::Bool(_, span) | Self::Null(span) => span.normalize(source),
            Self::Name(id) => id.normalize(source),
            Self::Call(call) => call.normalize(source),
            Self::Embed(file) => file.normalize(source),
            Self::Collect(collect) => collect.normalize(source),
            Self::Match(m) => m.normalize(source),
            Self::Fields(fields) | Self::Record(fields) => fields.normalize(source),
            Self::Construct(construct) => construct.normalize(source),
            Self::Elements(block) => block.normalize(source),
            Self::Index {
                base,
                index,
                brackets,
            } => {
                base.normalize(source);
                index.normalize(source);
                brackets.normalize(source);
            }
            Self::Field { base, dot, name } => {
                base.normalize(source);
                dot.normalize(source);
                name.normalize(source);
            }
            Self::List { items, span } => {
                items.normalize(source);
                span.normalize(source);
            }
            Self::Paren { inner, span } => {
                inner.normalize(source);
                span.normalize(source);
            }
            Self::Not { op, operand } | Self::Negative { op, operand } => {
                op.normalize(source);
                operand.normalize(source);
            }
            Self::Pipeline {
                input,
                stages,
                span,
            } => {
                input.normalize(source);
                stages.normalize(source);
                span.normalize(source);
            }
            Self::Test {
                operand,
                op,
                test,
                span,
            } => {
                operand.normalize(source);
                op.normalize(source);
                match test.as_mut() {
                    Predicate::Is(ty) => ty.normalize(source),
                    Predicate::Missing
                    | Predicate::Present
                    | Predicate::Null
                    | Predicate::HasValue => {}
                }
                span.normalize(source);
            }
            Self::Conditional {
                value,
                keyword,
                condition,
                alternative,
                fallback,
            } => {
                value.normalize(source);
                keyword.normalize(source);
                condition.normalize(source);
                alternative.normalize(source);
                fallback.normalize(source);
            }
            Self::Binary {
                op: _,
                op_span,
                left,
                right,
            } => {
                left.normalize(source);
                op_span.normalize(source);
                right.normalize(source);
            }
        }
    }
}
