//! Declarations before the first step of a source file.

use super::{ArgValue, Expr, Ident, Param, Span, Str, TypeRef, Values};

/// A top-level declaration, including its original spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decl {
    /// A module and the name under which the file refers to it.
    Import(Import),
    /// A single parameter or the named entries of a parameters block.
    Params(Vec<Param>),
    /// Arguments and policies shared by matching invocations.
    Defaults(Defaults),
    /// Static resources of this file.
    Resources(Resources),
    /// A reusable text or data template.
    Template(Box<Template>),
    /// A named test of a template.
    Test(Box<Test>),
}

impl Decl {
    /// The opening line of a declaration other than a parameter.
    pub fn header(&self) -> Option<Span> {
        match self {
            Self::Import(i) => Some(i.span),
            Self::Params(_) => None,
            Self::Defaults(d) => Some(d.header),
            Self::Resources(r) => Some(r.header),
            Self::Template(t) => Some(t.header),
            Self::Test(t) => Some(t.header),
        }
    }
}

/// An import, with its alias derived from the path when absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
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
    /// From `defaults` through the colon after the operation list.
    pub header: Span,
    /// Qualified names in source order. Empty without `for`.
    pub operations: Vec<Vec<Ident>>,
    /// The entries, using the argument form of an invocation.
    pub entries: Vec<super::Property>,
    /// Whether the entries stand on the header line.
    pub line: bool,
}

/// A block of resources local to a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resources {
    /// The opening line.
    pub header: Span,
    /// Entries in source order.
    pub assets: Vec<Asset>,
}

/// A text or binary resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    /// Its name under `resources`.
    pub name: Ident,
    /// The word `text` or `bytes`.
    pub kind: Ident,
    /// The path literal.
    pub path: Str,
}

/// A template, its local declarations and its single body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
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

/// `each: item in items` or `each: key, value in items`.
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
