//! The syntax tree of a source file.
//!
//! Short forms have nodes of their own, or a flag, so that the formatter sees
//! what the author wrote: the title in the head of a group is
//! [`Group::title`], and properties on the line of a head set
//! [`Invoke::line`]. The checker turns them into the canonical form.

use rcl_diag::Span;

mod decl;
pub use decl::*;

/// A source file: `UnitAnnotation* Import* Decl* Item* Output? EOF`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    /// The annotations of the whole file, such as `@unit.build`.
    pub annotations: Vec<Annotation>,
    /// Imports and declarations, in source order.
    pub declarations: Vec<Decl>,
    /// The `values` blocks and steps in source order.
    pub items: Vec<Item>,
    /// The output of the scenario, after all steps.
    pub output: Option<Output>,
    /// The whole file.
    pub span: Span,
}

impl File {
    /// Explicit scenario parameters in declaration order, including grouped entries.
    pub fn params(&self) -> impl Iterator<Item = &Param> {
        self.declarations
            .iter()
            .flat_map(|decl| match decl {
                Decl::Params(params) => params.entries.as_slice(),
                _ => &[],
            })
            .filter_map(|entry| match entry {
                ParamEntry::Named(param) => Some(param.as_ref()),
                ParamEntry::Embed(..) => None,
            })
    }
}

/// A name and where it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ident {
    /// The name.
    pub name: String,
    /// The name in the source.
    pub span: Span,
}

/// A type written in the source, such as `map[list[string]?]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeRef {
    /// The name, including any qualifiers.
    pub name: String,
    /// The name before the arguments and optional question mark.
    pub name_span: Span,
    /// The arguments inside brackets, in order.
    pub args: Vec<TypeRef>,
    /// Whether a question mark follows the type.
    pub nullable: bool,
    /// The whole type.
    pub span: Span,
}

impl std::fmt::Display for TypeRef {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(&self.name)?;
        if let Some((first, rest)) = self.args.split_first() {
            write!(out, "[{first}")?;
            for arg in rest {
                write!(out, ", {arg}")?;
            }
            out.write_str("]")?;
        }
        if self.nullable {
            out.write_str("?")?;
        }
        Ok(())
    }
}

/// A `param` declaration or an entry of a `params` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    /// The annotations before the parameter.
    pub annotations: Vec<Annotation>,
    /// The `params` header for an entry in a block.
    pub group: Option<Span>,
    /// The `primary` keyword, when present.
    pub primary: Option<Span>,
    /// The marker before the name, when present.
    pub marker: Option<Marker>,
    /// The name of the parameter.
    pub name: Ident,
    /// The written type, absent when the default supplies it.
    pub ty: Option<TypeRef>,
    /// The default, after `=`.
    pub default: Option<Expr>,
    /// From the first word of the declaration or entry to the type or default.
    pub span: Span,
}

/// A marker of a parameter: one more form of its argument that an
/// invocation can write (language.md, section 6.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Marker {
    /// Which marker.
    pub kind: MarkerKind,
    /// The word of the marker.
    pub span: Span,
}

/// The three markers of a parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerKind {
    /// A list parameter also takes one element.
    Single,
    /// A list of strings also takes a string literal, read as a command line.
    Command,
    /// A bytes parameter also takes a string, as its UTF-8 bytes.
    Utf8,
}

impl MarkerKind {
    /// The marker that the word `word` writes.
    pub fn from_word(word: &str) -> Option<MarkerKind> {
        match word {
            "single" => Some(MarkerKind::Single),
            "command" => Some(MarkerKind::Command),
            "utf8" => Some(MarkerKind::Utf8),
            _ => None,
        }
    }

    /// The word that writes the marker.
    pub fn word(self) -> &'static str {
        match self {
            MarkerKind::Single => "single",
            MarkerKind::Command => "command",
            MarkerKind::Utf8 => "utf8",
        }
    }
}

/// A statement of the sequence of steps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// A `values` block.
    Values(Values),
    /// An invocation of an operation.
    Invoke(Box<Invoke>),
    /// A group of steps with a title.
    Group(Box<Group>),
    /// A step that chooses one case by its subject.
    Match(Box<MatchStep>),
}

/// A group of steps, with its parts in source order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// The annotations before the group.
    pub annotations: Vec<Annotation>,
    /// The prefix properties before the group, as written.
    pub prefixes: Vec<Prefix>,
    /// The title in the head (short form S1), when written there. A
    /// prefix property or a property of the block can give it instead.
    pub title: Option<Expr>,
    /// The name of the result, when given.
    pub alias: Option<Ident>,
    /// From the keyword through the colon after the title or alias.
    pub header: Span,
    /// Group properties and local declarations, including the step suite.
    pub parts: Vec<GroupPart>,
    /// The whole group.
    pub span: Span,
}

impl Group {
    /// The properties of the group in canonical order (language.md,
    /// section 39.12): the prefix properties, then the properties of the
    /// block. Dotted keys with the same first part that stand next to each
    /// other form one block. The title in the head is not among them.
    pub fn properties(&self) -> Vec<Property> {
        let mut props: Vec<Property> = self
            .prefixes
            .iter()
            .map(|prefix| prefix.property.clone())
            .chain(self.parts.iter().filter_map(|part| match part {
                GroupPart::Property(property) => Some(property.as_ref().clone()),
                _ => None,
            }))
            .collect();
        crate::parser::merge_keys(&mut props, &mut Vec::new());
        props
    }
}

/// A part in the body of a group. A group can interleave properties
/// and declarations, but it has exactly one block of steps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupPart {
    /// A structural property shared with invocations.
    Property(Box<Property>),
    /// Defaults local to the group.
    Defaults(Defaults),
    /// Bindings local to the group.
    Values(Values),
    /// A handler local to the group.
    Handler(Handler),
    /// The header and the sessions of a sessions block of the group.
    Sessions(Span, Vec<Session>),
    /// `on`: the session that is the target of the group.
    On(On),
    /// The steps of the group.
    Steps(Suite),
}

/// The target of a group: `on: name`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct On {
    /// The word `on`.
    pub key: Span,
    /// The value. The check accepts the name of a session.
    pub value: Expr,
}

/// A `match` step, including an optional name for its result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchStep {
    /// The annotations before the step.
    pub annotations: Vec<Annotation>,
    /// The expression after `match`.
    pub subject: Expr,
    /// The name after `as`.
    pub alias: Option<Ident>,
    /// From `match` through the colon.
    pub header: Span,
    /// In source order, including a final `else` when present.
    pub cases: Vec<Case>,
    /// The entire step.
    pub span: Span,
}

/// A complete value chosen by matching a subject against literal patterns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchValue {
    /// The expression after `match`.
    pub subject: Expr,
    /// In source order, including a final `else` when present.
    pub arms: Vec<Arm>,
    /// From `match` through the final value.
    pub span: Span,
}

/// One alternative of a match value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arm {
    /// The patterns or `else`.
    pub head: CaseHead,
    /// The value supplied if the arm matches.
    pub value: Expr,
}

/// The body of a case in a `match` step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Case {
    /// The patterns or `else`.
    pub head: CaseHead,
    /// The steps and local values of this case.
    pub items: Vec<Item>,
    /// The optional final output of this case.
    pub output: Option<Output>,
    /// Whether a single invocation stands on the line of the patterns (S10).
    pub line: bool,
    /// From the first pattern or `else` through the last body token.
    pub span: Span,
}

/// The header common to a step case and a value arm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseHead {
    /// The alternatives in source order. Empty only for `else`.
    pub patterns: Vec<Pattern>,
    /// From the first pattern or `else` through the colon.
    pub span: Span,
}

/// A literal pattern with an optional sign on a number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    /// A minus sign, if present.
    pub minus: Option<Span>,
    /// A number, a static string, or a Boolean literal.
    pub literal: Expr,
}

/// `values:` and its bindings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Values {
    /// The bindings, in the order of the source.
    pub bindings: Vec<Binding>,
    /// Whether the bindings stand on the line of `values:` (short form S2).
    pub line: bool,
    /// From `values` to the end of the last binding.
    pub span: Span,
}

/// `name: value` in a `values` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// The annotations before the binding.
    pub annotations: Vec<Annotation>,
    /// The name that the binding declares.
    pub name: Ident,
    /// The value.
    pub value: Expr,
    /// From the name to the end of the value.
    pub span: Span,
}

/// An owner annotation, such as `@build(os): "linux"` or `@tags(install)`,
/// or a file annotation (language.md, chapter 40): a static statement about
/// its owner or about the file. It is no property of its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Annotation {
    /// The `@`.
    pub at: Span,
    /// Which annotation it is.
    pub kind: AnnotationKind,
    /// The words of the name, such as `nolint`, or `unit` and `build`.
    pub name: Vec<Ident>,
    /// The arguments in parentheses, when written.
    pub args: Option<Symbols>,
    /// The path of a property of the owner in square brackets, after the
    /// rules of `@nolint` (language.md, section 40.6).
    pub selector: Option<Selector>,
    /// The payload after the colon: the condition of `@build`, or the
    /// reason of `@nolint`, a string literal. `None` for `@tags` and
    /// `@unit.tags`.
    pub payload: Option<Expr>,
    /// From the `@` to the end of the payload or of the arguments.
    pub span: Span,
}

/// The annotations of the language (language.md, section 40.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotationKind {
    /// `@build`: the owner is built only for the targets of its condition.
    Build,
    /// `@unit.build`: the same for the whole file.
    UnitBuild,
    /// `@nolint`: the named lint rules report nothing about the owner.
    NoLint,
    /// `@tags`: the options `--tags` and `--skip-tags` of a program select
    /// the owner by the symbols (section 40.8).
    Tags,
    /// `@unit.tags`: the same for every step of the file.
    UnitTags,
    /// `@embed`: the text of a file of the project (chapter 23).
    Embed,
    /// `@embed.bytes`: its bytes.
    EmbedBytes,
}

/// The value annotations `@embed("./x")` and `@embed.bytes("./x")`
/// (language.md, chapter 23): the content of a file of the project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedFile {
    /// Whether the value is `bytes`, and not a `string`.
    pub bytes: bool,
    /// The path, a string literal without insertions.
    pub path: Str,
    /// From `(` to `)`.
    pub args: Span,
    /// From the `@` to the `)`.
    pub span: Span,
}

/// The arguments of an annotation in parentheses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbols {
    /// The symbols in source order.
    pub symbols: Vec<Symbol>,
    /// From `(` to `)`.
    pub span: Span,
}

/// The selector of `@nolint`, such as `[env.PATH]`: the path of one
/// property of the owner, written and never computed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selector {
    /// The parts of the path in source order.
    pub parts: Vec<Ident>,
    /// From `[` to `]`.
    pub span: Span,
}

impl Selector {
    /// The path with its parts joined by `.`, such as `env.PATH`.
    pub fn path(&self) -> String {
        let parts: Vec<&str> = self.parts.iter().map(|p| p.name.as_str()).collect();
        parts.join(".")
    }
}

/// A static symbol such as `os` or `exec-prefer-native`: identifiers
/// joined by hyphens with no space (language.md, section 33.14, rule 15).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    /// The symbol as written.
    pub name: String,
    /// The symbol in the source.
    pub span: Span,
}

/// A prefix property such as `@[policy.timeout]: 30s` (language.md,
/// section 39.12): a property of the owner on a line before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prefix {
    /// The `@`.
    pub at: Span,
    /// From `[` to `]`.
    pub key: Span,
    /// The property, as it would stand in the block of the owner.
    pub property: Property,
}

impl Prefix {
    /// From the `@` to the end of the value.
    pub fn span(&self) -> Span {
        self.at.to(self.property.span())
    }
}

/// An invocation with its header, guard and properties.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invoke {
    /// The annotations before the invocation.
    pub annotations: Vec<Annotation>,
    /// The prefix properties before the invocation, as written. The
    /// checker reads them through [`Invoke::properties`].
    pub prefixes: Vec<Prefix>,
    /// The parts of the head, such as `fs` and `read`.
    pub head: Vec<Ident>,
    /// The primary argument.
    pub primary: Option<Expr>,
    /// The name after `as`.
    pub alias: Option<Ident>,
    /// Whether the first property is a guard written on the header.
    pub header_guard: bool,
    /// The properties of the line or the block in source order, including a
    /// header guard if present.
    pub props: Vec<Property>,
    /// Whether the properties stand on the line of the head (short form
    /// S2). The nodes are the same as in a block.
    pub line: bool,
    /// From the head to the end of the last property; without the prefixes.
    pub span: Span,
}

impl Invoke {
    /// The properties of the invocation in canonical order (language.md,
    /// section 39.12): the prefix properties, then the header guard and
    /// the properties of the line or the block. Dotted keys with the same
    /// first part that stand next to each other form one block.
    pub fn properties(&self) -> Vec<Property> {
        self.sequence(&mut Vec::new())
    }

    /// [`Invoke::properties`], and the dotted keys that another entry
    /// separates from the earlier ones in `errors`. The header guard
    /// separates no dotted keys.
    pub(crate) fn sequence(&self, errors: &mut Vec<(Span, String)>) -> Vec<Property> {
        let (guard, body) = match self.props.split_first() {
            Some((guard, body)) if self.header_guard => (Some(guard), body),
            _ => (None, self.props.as_slice()),
        };
        let mut props: Vec<Property> = self
            .prefixes
            .iter()
            .map(|prefix| prefix.property.clone())
            .chain(body.iter().cloned())
            .collect();
        crate::parser::merge_keys(&mut props, errors);
        if let Some(guard) = guard {
            let head = self.head[0].span.start;
            let at = props.iter().take_while(|p| p.span().start < head).count();
            props.insert(at, guard.clone());
        }
        props
    }

    /// The operation head with an explicit current target removed (S4).
    /// Keep a qualifier when removing it would turn the name into syntax,
    /// such as a declaration or a match step. The original spans stay in
    /// the tree for diagnostics and for printing comments.
    pub fn operation_head(&self) -> &[Ident] {
        let mut path = self.head.as_slice();
        while let [first, next, ..] = path {
            if first.name != "target" || !crate::parser::head_word(&next.name) {
                break;
            }
            path = &path[1..];
        }
        path
    }
}

/// A nested sequence of items with no scenario output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suite {
    /// The opening line through the colon.
    pub header: Span,
    /// Steps and local values, in source order.
    pub items: Vec<Item>,
    /// From the header through the last item.
    pub span: Span,
}

/// When an attached suite should run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hook {
    /// After a failure.
    OnFailure,
    /// Regardless of the outcome.
    Always,
}

impl Hook {
    /// The spelling of the hook.
    pub fn text(self) -> &'static str {
        match self {
            Self::OnFailure => "on failure",
            Self::Always => "always",
        }
    }
}

/// A property of an invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Property {
    /// A block that runs on a specified outcome.
    Hook {
        /// The event that triggers the block.
        kind: Hook,
        /// The nested sequence.
        body: Suite,
    },
    /// One iteration for each item in a collection.
    Each(Each),
    /// A limit on the executions of a step or on its failures.
    Limit {
        /// `concurrency`, `maxFailures` or `sharedLimit`.
        name: Ident,
        /// The limit expression.
        value: Expr,
    },
    /// Handlers notified when the operation changes something.
    Notify {
        /// The word `notify`.
        key: Span,
        /// One or more names in declaration order.
        names: Vec<Ident>,
        /// Whether the source used brackets, even for one handler.
        bracketed: bool,
        /// From the keyword through the last name or closing bracket.
        span: Span,
    },
    /// `deferHandlers: true` or `false`: whether the scope around a module
    /// invocation or a group runs its handlers (language.md, section 27.8).
    DeferHandlers {
        /// The word `deferHandlers`.
        key: Span,
        /// The value.
        value: bool,
        /// The word of the value.
        at: Span,
    },
    /// Redaction of the result or some of its fields.
    Sensitive {
        /// The word `sensitive`.
        key: Span,
        /// An expression naming the sensitive fields or a boolean.
        value: Expr,
    },
    /// A property that holds fields: `policy`, `args`, `using` or
    /// `outputs` (language.md, section 11.2).
    Fields {
        /// The word of the property.
        name: Ident,
        /// Whether the source writes the entries between braces. Their span
        /// is the span of the braces then.
        braces: bool,
        /// The entries of this property.
        fields: Fields,
    },
    /// `when: guard`.
    When {
        /// The word `when`.
        key: Span,
        /// The guard.
        value: Expr,
    },
    /// `title: text`: what the step does, for the person who watches the
    /// run (language.md, section 12.8).
    Title {
        /// The word `title`.
        key: Span,
        /// The title.
        value: Expr,
    },
    /// `output: value` or `output: type = value`.
    Output(Output),
    /// `forward source`, in the block or on the line of a module
    /// invocation: arguments from the fields of a record (language.md,
    /// section 18.5).
    Forward(Forward),
    /// `name: value`, an argument of the operation.
    Arg {
        /// The name of the argument.
        name: Ident,
        /// Its value.
        value: ArgValue,
    },
}

impl Property {
    /// The property in the source, from its name to the end of its value.
    pub fn span(&self) -> Span {
        match self {
            Property::When { key, value } | Property::Title { key, value } => key.to(value.span()),
            Property::Hook { body, .. } => body.span,
            Property::Each(each) => each.key.to(each.items.span()),
            Property::Limit { name, value } => name.span.to(value.span()),
            Property::Notify { span, .. } => *span,
            Property::DeferHandlers { key, at, .. } => key.to(*at),
            Property::Sensitive { key, value } => key.to(value.span()),
            Property::Fields { name, fields, .. } => name.span.to(fields.span),
            Property::Output(output) => output.span,
            Property::Forward(forward) => forward.span,
            Property::Arg { name, value } => name.span.to(value.span()),
        }
    }
}

/// `output: value` or `output: type = value`, of an invocation or of the
/// scenario, or `outputs:` and a block of fields of the scenario
/// (language.md, section 13.8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// The `@nolint` annotations before the output of a file or of a case.
    pub annotations: Vec<Annotation>,
    /// The word `output` or `outputs`.
    pub key: Span,
    /// Whether the word is `outputs`. The value is then a block of fields.
    pub fields: bool,
    /// The type before `=`.
    pub ty: Option<TypeRef>,
    /// The value.
    pub value: Expr,
    /// From `output` to the end of the value.
    pub span: Span,
}

/// The value of an argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgValue {
    /// An expression.
    Expr(Expr),
    /// A block of fields that builds a map or record (language.md, section 11.2).
    Fields(Fields),
}

impl ArgValue {
    /// The value in the source.
    pub fn span(&self) -> Span {
        match self {
            ArgValue::Expr(expr) => expr.span(),
            ArgValue::Fields(fields) => fields.span,
        }
    }

    /// The fields of a block of fields or of braces without a type.
    pub fn fields(&self) -> Option<&Fields> {
        match self {
            ArgValue::Fields(fields) => Some(fields),
            ArgValue::Expr(Expr::Record(fields)) => Some(fields),
            ArgValue::Expr(_) => None,
        }
    }
}

/// A block of fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fields {
    /// A shallow field selection in a typed construction.
    pub forward: Option<Box<Forward>>,
    /// Whether this level of nesting was written with a dotted key.
    pub dotted: bool,
    /// The fields, in the order of the source.
    pub fields: Vec<Field>,
    /// Whether the fields stand on the line of the name of the argument.
    pub line: bool,
    /// From the first entry to the end of the last one.
    pub span: Span,
}

/// A type and what it builds (language.md, section 4.4). The grammar knows
/// no names of types: the check says whether the type exists and takes the
/// body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Construct {
    /// The type before the brace or the colon.
    pub ty: TypeRef,
    /// The braces or the block.
    pub body: Body,
}

impl Construct {
    /// The fields between the braces or in the block. `None` for a block
    /// of elements.
    pub fn fields(&self) -> Option<&Fields> {
        match &self.body {
            Body::Braces(fields) | Body::Fields(fields) => Some(fields),
            Body::Elements(_) => None,
        }
    }

    /// From the type to the closing brace or the end of the block.
    pub fn span(&self) -> Span {
        self.ty.span.to(match &self.body {
            Body::Braces(fields) | Body::Fields(fields) => fields.span,
            Body::Elements(elements) => elements.span,
        })
    }
}

/// What follows the type of a [`Construct`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// `T {…}`, a typed record literal, which is a part of an expression.
    /// The span of the fields is the span of the braces.
    Braces(Fields),
    /// `T:` and a block of fields or entries.
    Fields(Fields),
    /// `T:` and a block of list elements.
    Elements(Elements),
}

/// A list written as a block with a dash before each element (language.md,
/// section 11.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elements {
    /// The elements in source order.
    pub items: Vec<Element>,
    /// From the first dash through the last element.
    pub span: Span,
}

impl Elements {
    /// The values of the elements in source order.
    pub fn values(&self) -> impl ExactSizeIterator<Item = &Expr> {
        self.items.iter().map(|element| &element.value)
    }
}

/// An element of a list block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element {
    /// The `@nolint` annotations before the dash (language.md, section 40.2).
    pub annotations: Vec<Annotation>,
    /// The value after the dash.
    pub value: Expr,
}

/// A record source, optionally restricted to named fields (section 18.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forward {
    /// A name followed by zero or more field reads.
    pub source: Expr,
    /// The fields named in the filter. An empty list means no filter.
    pub names: Vec<Ident>,
    /// The brackets of a filter, including its names and comments.
    pub brackets: Option<Span>,
    /// Whether the filter excludes the listed fields.
    pub except: bool,
    /// From `forward` to the last token of the directive.
    pub span: Span,
}

/// A key and its value in a block or record literal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    /// The key.
    pub key: Key,
    /// The value.
    pub value: Expr,
    /// From the key to the end of the value.
    pub span: Span,
}

impl Field {
    /// A shorthand read shares its identifier with the key. An
    /// explicit value always starts after the colon.
    pub fn shorthand(&self) -> bool {
        matches!((&self.key, &self.value), (Key::Name(key), Expr::Name(value)) if key.span == value.span)
    }
}

/// The key of a field (language.md, section 11.2). The expected type of
/// the block decides what it means: in a map, a bare name is a literal
/// string; in a record, a quoted key cannot insert a value (`RCL1204`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    /// An identifier. Its spelling is the key in every block.
    Name(Ident),
    /// A string literal, which can insert values.
    Str(Str),
}

impl Key {
    /// The key in the source.
    pub fn span(&self) -> Span {
        match self {
            Key::Name(id) => id.span,
            Key::Str(s) => s.span,
        }
    }
}

/// One argument of a function call, in source order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallArg {
    /// The argument label for a named argument.
    pub name: Option<Ident>,
    /// The expression after the optional label.
    pub value: Expr,
}

/// A call to a named function, with optional explicit type arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// The nonempty path of the function.
    pub path: Vec<Ident>,
    /// Types between the brackets.
    pub types: Vec<TypeRef>,
    /// Value arguments, including any positional arguments first.
    pub args: Vec<CallArg>,
    /// Both parentheses and their contents. Absent only for a bare pipeline stage.
    pub parens: Option<Span>,
    /// From the function name through the final type or argument.
    pub span: Span,
}

impl Call {
    /// The function name, with dots between its parts.
    pub fn name(&self) -> String {
        self.path
            .iter()
            .map(|part| part.name.as_str())
            .collect::<Vec<_>>()
            .join(".")
    }
}

/// A named stage of a pipeline. Its input is the preceding value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stage {
    /// The pipeline operator.
    pub pipe: Span,
    /// Whether this operator starts a continuation line.
    pub new_line: bool,
    /// The function and its explicit arguments.
    pub call: Call,
}

/// A list or map built by visiting another collection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collect {
    /// A bracketed list comprehension uses the same iteration as a block.
    pub comprehension: bool,
    /// The word `collect` or the opening bracket.
    pub marker: Span,
    /// The source and names of each element. Only a block that breaks the
    /// constraint of section 33.15 has none, and the parser reports it.
    pub each: Option<Each>,
    /// An optional filter, with its keyword.
    pub when: Option<(Span, Expr)>,
    /// An optional map key, with its keyword.
    pub key: Option<(Span, Expr)>,
    /// The value of each accepted element. Only a block that breaks the
    /// constraint of section 33.15 has none, and the parser reports it.
    pub item: Option<Box<ArgValue>>,
    /// The whole construct.
    pub span: Span,
}

/// An expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expr {
    /// An integer literal.
    Int(Span),
    /// A number with a fraction.
    Float(Span),
    /// A duration, such as `1m30s`.
    Duration(Span),
    /// A string literal.
    Str(Box<Str>),
    /// `true` or `false`.
    Bool(bool, Span),
    /// `null`.
    Null(Span),
    /// A name.
    Name(Ident),
    /// A named function call.
    Call(Box<Call>),
    /// A file of the project.
    Embed(Box<EmbeddedFile>),
    /// A collection built by iteration.
    Collect(Box<Collect>),
    /// A block that chooses a value by its subject.
    Match(Box<MatchValue>),
    /// A block of fields in a value position (language.md, section 11.2).
    Fields(Box<Fields>),
    /// A braced record expression. Its labels are always static.
    Record(Box<Fields>),
    /// A typed record literal or a typed block (language.md, section 4.4).
    Construct(Box<Construct>),
    /// A subscript on any expression.
    Index {
        /// The indexed value.
        base: Box<Expr>,
        /// The index or key.
        index: Box<Expr>,
        /// Both brackets and their contents.
        brackets: Span,
    },
    /// `base.name`.
    Field {
        /// The value whose field is read.
        base: Box<Expr>,
        /// The dot that selects the field.
        dot: Span,
        /// The name of the field.
        name: Ident,
    },
    /// A block with a dash before each list element.
    Elements(Elements),
    /// `[a, b]`.
    List {
        /// The elements.
        items: Vec<Expr>,
        /// From `[` to `]`.
        span: Span,
    },
    /// `(inner)`.
    Paren {
        /// The expression in the parentheses.
        inner: Box<Expr>,
        /// From `(` to `)`.
        span: Span,
    },
    /// `not operand`.
    Not {
        /// The word `not`.
        op: Span,
        /// The operand.
        operand: Box<Expr>,
    },
    /// A value followed by one or more pipeline stages.
    Pipeline {
        /// The expression before the first stage.
        input: Box<Expr>,
        /// Stages in execution order.
        stages: Vec<Stage>,
        /// From the input through the last stage.
        span: Span,
    },
    /// A unary minus.
    Negative {
        /// The minus sign.
        op: Span,
        /// The expression after the sign.
        operand: Box<Expr>,
    },
    /// A presence, null or type test.
    Test {
        /// The expression under test.
        operand: Box<Expr>,
        /// The word `is` or `has`.
        op: Span,
        /// The test after the expression.
        test: Box<Predicate>,
        /// The whole expression, including the test.
        span: Span,
    },
    /// `value if condition else fallback`.
    Conditional {
        /// The value chosen for a true condition.
        value: Box<Expr>,
        /// The word `if`.
        keyword: Span,
        /// The condition.
        condition: Box<Expr>,
        /// The word `else`.
        alternative: Span,
        /// The value chosen for a false condition.
        fallback: Box<Expr>,
    },
    /// `left op right`.
    Binary {
        /// The operator.
        op: BinOp,
        /// The operator in the source.
        op_span: Span,
        /// The left operand.
        left: Box<Expr>,
        /// The right operand.
        right: Box<Expr>,
    },
}

impl Expr {
    /// Whether parsing the value already consumed the end of its last line.
    pub(crate) fn ends_line(&self) -> bool {
        matches!(self, Self::Match(_) | Self::Elements(_))
            || matches!(self, Self::Construct(c) if !matches!(c.body, Body::Braces(_)))
            || matches!(self, Self::Collect(c) if !c.comprehension)
            || matches!(self, Self::Fields(f) if !f.line)
    }

    /// The elements of a list in brackets or of a list block, also of a
    /// typed one. `None` for another expression.
    pub fn elements(&self) -> Option<Vec<&Expr>> {
        let block = match self {
            Expr::List { items, .. } => return Some(items.iter().collect()),
            Expr::Elements(block) => block,
            Expr::Construct(construct) => match &construct.body {
                Body::Elements(block) => block,
                Body::Braces(_) | Body::Fields(_) => return None,
            },
            _ => return None,
        };
        Some(block.values().collect())
    }

    /// The expression in the source.
    pub fn span(&self) -> Span {
        match self {
            Expr::Int(s) | Expr::Float(s) | Expr::Duration(s) | Expr::Null(s) => *s,
            Expr::Bool(_, s) => *s,
            Expr::Str(s) => s.span,
            Expr::Name(id) => id.span,
            Expr::Call(call) => call.span,
            Expr::Embed(file) => file.span,
            Expr::Collect(collect) => collect.span,
            Expr::Match(value) => value.span,
            Expr::Fields(fields) | Expr::Record(fields) => fields.span,
            Expr::Construct(construct) => construct.span(),
            Expr::Index { base, brackets, .. } => base.span().to(*brackets),
            Expr::Field { base, name, .. } => base.span().to(name.span),
            Expr::Elements(elements) => elements.span,
            Expr::List { span, .. } | Expr::Paren { span, .. } => *span,
            Expr::Not { op, operand } | Expr::Negative { op, operand } => op.to(operand.span()),
            Expr::Test { span, .. } | Expr::Pipeline { span, .. } => *span,
            Expr::Conditional {
                value, fallback, ..
            } => value.span().to(fallback.span()),
            Expr::Binary { left, right, .. } => left.span().to(right.span()),
        }
    }
}

/// The predicate of a test expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Predicate {
    /// `is missing`
    Missing,
    /// `is present`
    Present,
    /// `is null`
    Null,
    /// `has value`
    HasValue,
    /// `is Type`
    Is(TypeRef),
}

/// A binary operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    /// `or`
    Or,
    /// `and`
    And,
    /// `==`
    Eq,
    /// `!=`
    NotEq,
    /// `+`
    Add,
    /// `*`
    Mul,
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `>`
    Gt,
    /// `>=`
    Ge,
    /// `in`
    In,
    /// `not in`
    NotIn,
    /// `??`
    Coalesce,
    /// `-`
    Sub,
    /// `/`
    Div,
    /// `%`
    Rem,
}

impl BinOp {
    /// The text of the operator.
    pub fn text(self) -> &'static str {
        match self {
            BinOp::Or => "or",
            BinOp::And => "and",
            BinOp::Eq => "==",
            BinOp::NotEq => "!=",
            BinOp::Add => "+",
            BinOp::Mul => "*",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::In => "in",
            BinOp::NotIn => "not in",
            BinOp::Coalesce => "??",
            BinOp::Sub => "-",
            BinOp::Div => "/",
            BinOp::Rem => "%",
        }
    }
}

/// A quoted string, a block literal or the body of a template file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Str {
    /// The pieces, in the order of the source.
    pub pieces: Vec<Piece>,
    /// Whether the literal is in single quotes.
    pub raw: bool,
    /// Original lines of a block literal for formatting.
    pub block: Option<Box<crate::token::Block>>,
    /// The source covered by the literal, including quotes or a marker.
    pub span: Span,
}

impl Str {
    /// The decoded text of a literal with no insertions.
    pub fn literal(&self) -> Option<String> {
        let mut text = String::new();
        for piece in &self.pieces {
            match piece {
                Piece::Text { text: part, .. } => text.push_str(part),
                Piece::Escape { ch, .. } => text.push(*ch),
                Piece::Name(_) | Piece::Insert { .. } | Piece::Fragments { .. } => return None,
            }
        }
        Some(text)
    }

    /// Whether the literal inserts a value.
    pub fn has_insertion(&self) -> bool {
        self.pieces.iter().any(|p| {
            matches!(
                p,
                Piece::Name(_) | Piece::Insert { .. } | Piece::Fragments { .. }
            )
        })
    }
}

/// A piece of a string literal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    /// Characters as they stand in the source.
    Text {
        /// The characters.
        text: String,
        /// Where they stand.
        span: Span,
    },
    /// One character from an escape, `$$` or `''`. It has the position of
    /// the first byte of the escape.
    Escape {
        /// The character.
        ch: char,
        /// The escape.
        span: Span,
    },
    /// `$name`. The span of the identifier covers the name without `$`.
    Name(Ident),
    /// A whole line containing `$[expression]`.
    Fragments {
        /// The expression yielding the fragments.
        expr: Expr,
        /// From `$[` to `]`.
        span: Span,
        /// Spaces before the dollar sign beyond the margin.
        indent: String,
        /// Whether a line feed follows this insertion after chomping.
        line_feed: bool,
    },
    /// `$(expression)`.
    Insert {
        /// The expression.
        expr: Expr,
        /// From `$(` to `)`.
        span: Span,
    },
}
