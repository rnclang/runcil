//! Declarations before the first step of a source file.

use super::{Annotation, ArgValue, Expr, File, Ident, Param, Span, Str, TypeRef, Values};

/// A top-level declaration, including its original spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decl {
    /// A module and the name under which the file refers to it.
    Import(Import),
    /// A single parameter or the entries of a parameters block.
    Params(Params),
    /// A secret: a value that the scenario needs and never shows
    /// (language.md, section 24.1).
    Secret(Secret),
    /// A required session supplied by the caller.
    Session(Box<Session>),
    /// The header and configured sessions of a sessions block.
    Sessions(Span, Vec<Session>),
    /// A named record type and its members.
    Record(Record),
    /// Arguments and policies shared by matching invocations.
    Defaults(Defaults),
    /// A reusable text or data template.
    Template(Box<Template>),
    /// A named sequence notified by operations in this scope.
    Handler(Handler),
    /// A named test of a template.
    Test(Box<Test>),
    /// An operation of this file: a module whose file is its block.
    Operation(Box<Operation>),
}

impl Decl {
    /// The opening line of a declaration other than a parameter.
    pub fn header(&self) -> Option<Span> {
        match self {
            Self::Import(i) => Some(i.span),
            Self::Params(_) => None,
            Self::Secret(s) => Some(s.span),
            Self::Session(s) => Some(s.header),
            Self::Sessions(header, _) => Some(*header),
            Self::Record(record) => Some(record.header),
            Self::Defaults(d) => Some(d.header),
            Self::Template(t) => Some(t.header),
            Self::Test(t) => Some(t.header),
            Self::Handler(h) => Some(h.body.header),
            Self::Operation(o) => Some(o.header),
        }
    }
}

/// `operation name:` and its block (language.md, section 13.17).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation {
    /// The annotations before the operation.
    pub annotations: Vec<Annotation>,
    /// The name of the operation.
    pub name: Ident,
    /// From the word `operation` through the colon.
    pub header: Span,
    /// The block, as the file of a module: parameters, secrets, sessions,
    /// `defaults` and handlers, then `values` and steps, then the output.
    /// It has no annotations of its own and no other declarations.
    pub body: File,
    /// The whole declaration.
    pub span: Span,
}

/// A `param` declaration, or a `params` block with its entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Params {
    /// The annotations before a `params` block. The annotations before a
    /// single parameter belong to the parameter.
    pub annotations: Vec<Annotation>,
    /// The parameter, or the entries of the block.
    pub entries: Vec<ParamEntry>,
}

/// A named sequence of steps and values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handler {
    /// The annotations before a handler declaration.
    pub annotations: Vec<Annotation>,
    /// The name after `handler`.
    pub name: Ident,
    /// The body, including the header starting with `handler`.
    pub body: super::Suite,
}

/// A parameter named here or an embedded record supplying several parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParamEntry {
    /// A single parameter, possibly inside a block.
    Named(Box<Param>),
    /// The header of the block and the embedded type.
    Embed(Span, Embed),
}

/// `secret name: T`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Secret {
    /// The annotations before the secret.
    pub annotations: Vec<Annotation>,
    /// The name of the secret.
    pub name: Ident,
    /// The type, `string` or `bytes` in a valid scenario.
    pub ty: TypeRef,
    /// From the keyword through the type.
    pub span: Span,
}

/// A session requirement or an entry of a sessions block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// The `@nolint` annotations before it.
    pub annotations: Vec<super::Annotation>,
    /// From the keyword or name through the type.
    pub header: Span,
    /// The local session name.
    pub name: Ident,
    /// The type or interface of the session.
    pub ty: TypeRef,
    /// Settings of a configured session, when given.
    pub settings: Option<super::Fields>,
}

/// A record type declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// The annotations before the record type.
    pub annotations: Vec<Annotation>,
    /// The declared type name.
    pub name: Ident,
    /// Names in square brackets, in declaration order.
    pub formals: Vec<Ident>,
    /// From the keyword through the colon.
    pub header: Span,
    /// Fields and embedded types in source order.
    pub members: Vec<Member>,
}

/// One entry in a record declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Member {
    /// An explicitly named field.
    Field(Box<RecordField>),
    /// Fields supplied by another type.
    Embed(Embed),
}

/// A field declaration. Optionality and nullability are independent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordField {
    /// The name before the question mark or colon.
    pub name: Ident,
    /// The question mark attached to the field name, if present.
    pub optional: Option<Span>,
    /// The type after the colon.
    pub ty: TypeRef,
    /// The value after the equals sign.
    pub default: Option<Expr>,
    /// From the name through the type or default.
    pub span: Span,
}

/// An embedded record type in a record or parameter list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Embed {
    /// The type that supplies fields.
    pub ty: TypeRef,
    /// From the keyword through the type.
    pub span: Span,
}

/// An import, with its alias derived from the path when absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    /// The annotations before the import.
    pub annotations: Vec<Annotation>,
    /// Path without value insertions.
    pub path: Str,
    /// The local module name. Its span is the path for an implicit alias.
    pub alias: Ident,
    /// Whether the alias is the one the path implies.
    pub default_alias: bool,
    /// From the keyword to the path or alias.
    pub span: Span,
}

/// A block of common settings. With no operation list only policies apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Defaults {
    /// The annotations before the declaration.
    pub annotations: Vec<Annotation>,
    /// From `defaults` through the colon after the operation list.
    pub header: Span,
    /// Qualified names in source order. Empty without `for`.
    pub operations: Vec<Vec<Ident>>,
    /// The entries, using the argument form of an invocation.
    pub entries: Vec<super::Property>,
    /// Whether the entries stand on the header line.
    pub line: bool,
}

/// A template, its local declarations and its single body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    /// The annotations before the template.
    pub annotations: Vec<Annotation>,
    /// Its opening line, from `template` through the colon.
    pub header: Span,
    /// Name of the template.
    pub name: Ident,
    /// The type after `returns`, if given.
    pub result: Option<TypeRef>,
    /// Local declarations before the body, in order.
    pub parts: Vec<TemplatePart>,
    /// The `text`, `data` or `source` value.
    pub body: NamedValue,
}

/// A declaration local to a template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplatePart {
    /// One parameter.
    Param(Box<Param>),
    /// A block of bindings.
    Values(Values),
    /// A named sequence of fragments.
    Section(Section),
}

/// A property of a declaration with an expression or field block as its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedValue {
    /// The property name.
    pub key: Ident,
    /// The right-hand side.
    pub value: ArgValue,
}

/// An optionally repeated or conditional section of a template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// The opening line.
    pub header: Span,
    /// The name that the template uses to refer to the fragments.
    pub name: Ident,
    /// Repetition, guard and separator in source order.
    pub parts: Vec<SectionPart>,
    /// The text of one fragment.
    pub text: NamedValue,
}

/// One property before the text of a section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SectionPart {
    /// A repetition.
    Each(Each),
    /// A condition and its keyword.
    When(Span, Expr),
    /// The separator and its keyword.
    Separator(Span, Expr),
}

/// `each: item in items`, `each: key, value in items` or `for item in items`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Each {
    /// The keyword.
    pub key: Span,
    /// The names before `in`.
    pub names: Vec<Ident>,
    /// The expression after `in`.
    pub items: Expr,
}

/// A named test, with its target, optional input and expected value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Test {
    /// The annotations before the test.
    pub annotations: Vec<Annotation>,
    /// The opening line, starting at the `test` keyword.
    pub header: Span,
    /// A name without insertions.
    pub name: Str,
    /// The `template` keyword.
    pub key: Span,
    /// The parts of the template name.
    pub target: Vec<Ident>,
    /// An optional input.
    pub input: Option<NamedValue>,
    /// The expected value.
    pub expect: NamedValue,
}
