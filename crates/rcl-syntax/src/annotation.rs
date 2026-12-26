//! The definitions of the annotations (language.md, section 40.2): where each
//! one stands, before which owners, and what it takes. The parser reads all
//! annotations in one form and compares them with this table.

use crate::ast::AnnotationKind;
use Owner as O;

/// A construct that an owner annotation can stand before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner {
    Import,
    Parameter,
    Params,
    Secret,
    Type,
    Template,
    Test,
    Defaults,
    Handler,
    Operation,
    Session,
    Sessions,
    SessionEntry,
    Values,
    Binding,
    Invocation,
    Group,
    Match,
    Output,
    Element,
    /// No construct of the language takes an annotation there.
    Nothing,
}

impl Owner {
    /// The owner in a message, after "before".
    pub(crate) fn name(self) -> &'static str {
        match self {
            O::Import => "an import",
            O::Parameter => "a parameter",
            O::Params => "a params block",
            O::Secret => "a secret",
            O::Type => "a record type",
            O::Template => "a template",
            O::Test => "a test",
            O::Defaults => "defaults",
            O::Handler => "a handler",
            O::Operation => "an operation",
            O::Session => "a required session",
            O::Sessions => "a sessions block",
            O::SessionEntry => "an entry of sessions",
            O::Values => "a values block",
            O::Binding => "a binding of values",
            O::Invocation => "an invocation",
            O::Group => "a group",
            O::Match => "a match step",
            O::Output => "an output",
            O::Element => "an element of a list",
            O::Nothing => "this construct",
        }
    }
}

/// Where an annotation stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    /// Before an owner that is one of these.
    Owner(&'static [Owner]),
    /// At the start of the file.
    File,
    /// In the place of a value.
    Value,
}

/// The arguments that an annotation takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Takes {
    /// One identifier or none.
    Selector,
    /// One symbol or more.
    Symbols,
    /// One string literal.
    Text,
}

/// The payload that an annotation needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Payload {
    Nothing,
    /// The condition of a build target: with an argument a string or a list
    /// of strings, without one an expression.
    Condition,
    /// A string literal.
    Reason,
}

/// The definition of an annotation.
#[derive(Debug)]
pub(crate) struct Definition {
    pub(crate) name: &'static str,
    pub(crate) kind: AnnotationKind,
    pub(crate) place: Place,
    pub(crate) takes: Takes,
    /// Whether the path of a property can follow the arguments.
    pub(crate) selector: bool,
    pub(crate) payload: Payload,
}

const STEPS: &[Owner] = &[O::Invocation, O::Group, O::Match];
const SELECTED: &[Owner] = &[
    O::Import,
    O::Parameter,
    O::Params,
    O::Secret,
    O::Type,
    O::Template,
    O::Test,
    O::Defaults,
    O::Handler,
    O::Operation,
    O::Binding,
    O::Invocation,
    O::Group,
    O::Match,
];
const LINTED: &[Owner] = &[
    O::Import,
    O::Parameter,
    O::Secret,
    O::Type,
    O::Template,
    O::Operation,
    O::Session,
    O::SessionEntry,
    O::Binding,
    O::Invocation,
    O::Group,
    O::Output,
    O::Element,
];

const DEFINITIONS: [Definition; 7] = [
    Definition {
        name: "build",
        kind: AnnotationKind::Build,
        place: Place::Owner(SELECTED),
        takes: Takes::Selector,
        selector: false,
        payload: Payload::Condition,
    },
    Definition {
        name: "unit.build",
        kind: AnnotationKind::UnitBuild,
        place: Place::File,
        takes: Takes::Selector,
        selector: false,
        payload: Payload::Condition,
    },
    Definition {
        name: "nolint",
        kind: AnnotationKind::NoLint,
        place: Place::Owner(LINTED),
        takes: Takes::Symbols,
        selector: true,
        payload: Payload::Reason,
    },
    Definition {
        name: "tags",
        kind: AnnotationKind::Tags,
        place: Place::Owner(STEPS),
        takes: Takes::Symbols,
        selector: false,
        payload: Payload::Nothing,
    },
    Definition {
        name: "unit.tags",
        kind: AnnotationKind::UnitTags,
        place: Place::File,
        takes: Takes::Symbols,
        selector: false,
        payload: Payload::Nothing,
    },
    Definition {
        name: "embed",
        kind: AnnotationKind::Embed,
        place: Place::Value,
        takes: Takes::Text,
        selector: false,
        payload: Payload::Nothing,
    },
    Definition {
        name: "embed.bytes",
        kind: AnnotationKind::EmbedBytes,
        place: Place::Value,
        takes: Takes::Text,
        selector: false,
        payload: Payload::Nothing,
    },
];

/// The definition of the annotation with this name.
pub(crate) fn definition(name: &str) -> Option<&'static Definition> {
    DEFINITIONS.iter().find(|d| d.name == name)
}

/// The definition of an owner annotation or of a file annotation.
pub(crate) fn of(kind: AnnotationKind) -> &'static Definition {
    let found = DEFINITIONS.iter().find(|d| d.kind == kind);
    found.expect("every kind has a definition")
}
