//! Feeds arbitrary bytes to the parser. It must not panic and must end,
//! every span of the tree must lie in the text, and the diagnostics must be
//! in the order of their positions.

#![no_main]

use libfuzzer_sys::fuzz_target;
use rcl_syntax::ast::{Decl, GroupPart, Item, Member, ParamEntry, Property, Session, TemplatePart};
use rcl_syntax::parse;

fuzz_target!(|data: &[u8]| {
    let template = rcl_syntax::parse_template("fuzz.rclt", data);
    assert_eq!(template.body.is_some(), template.diagnostics.is_empty());
    for diagnostic in &template.diagnostics {
        let _ = diagnostic.render(std::slice::from_ref(&template.source), true);
    }
    let parsed = parse("fuzz.rcl", data);
    let len = parsed.source.text().len() as u32;
    let inside = |span: rcl_diag::Span| span.start <= span.end && span.end <= len;
    let session = |s: &Session| {
        inside(s.header)
            && inside(s.name.span)
            && inside(s.ty.span)
            && s.settings.as_ref().is_none_or(|f| inside(f.span))
    };
    for file in &parsed.embeds {
        assert!(inside(file.span) && inside(file.args) && inside(file.path.span));
        assert!(file.span.start < file.args.start && file.args.end == file.span.end);
    }
    let mut items: Vec<_> = parsed.file.items.iter().collect();
    let mut declarations: Vec<_> = parsed.file.declarations.iter().collect();
    while let Some(decl) = declarations.pop() {
        if let Some(header) = decl.header() {
            assert!(inside(header));
        }
        match decl {
            Decl::Import(i) => assert!(inside(i.path.span) && inside(i.alias.span)),
            Decl::Params(params) => {
                for entry in &params.entries {
                    match entry {
                        ParamEntry::Named(p) => {
                            assert!(
                                inside(p.span) && p.ty.as_ref().is_none_or(|ty| inside(ty.span))
                            )
                        }
                        ParamEntry::Embed(header, e) => {
                            assert!(inside(*header) && inside(e.span) && inside(e.ty.span))
                        }
                    }
                }
            }
            Decl::Secret(s) => {
                assert!(inside(s.span) && inside(s.name.span) && inside(s.ty.span));
            }
            Decl::Session(s) => {
                assert!(inside(s.name.span) && inside(s.ty.span) && s.settings.is_none());
            }
            Decl::Sessions(_, entries) => {
                assert!(entries.iter().all(session));
            }
            Decl::Record(record) => {
                assert!(inside(record.header) && inside(record.name.span));
                assert!(record.formals.iter().all(|id| inside(id.span)));
                for member in &record.members {
                    match member {
                        Member::Field(f) => assert!(inside(f.span) && inside(f.ty.span)),
                        Member::Embed(e) => assert!(inside(e.span) && inside(e.ty.span)),
                    }
                }
            }
            Decl::Defaults(defaults) => {
                for operation in &defaults.operations {
                    assert!(operation.iter().all(|id| inside(id.span)));
                }
                assert!(defaults.entries.iter().all(|entry| inside(entry.span())));
            }
            Decl::Template(t) => {
                for part in &t.parts {
                    match part {
                        TemplatePart::Param(p) => assert!(inside(p.span)),
                        TemplatePart::Values(v) => assert!(inside(v.span)),
                        TemplatePart::Section(s) => {
                            assert!(inside(s.header) && inside(s.text.value.span()))
                        }
                    }
                }
                assert!(inside(t.body.value.span()));
            }
            Decl::Handler(h) => {
                assert!(inside(h.name.span) && inside(h.body.span));
                items.extend(&h.body.items);
            }
            Decl::Operation(o) => {
                assert!(inside(o.name.span) && inside(o.span) && inside(o.body.span));
                declarations.extend(&o.body.declarations);
                items.extend(&o.body.items);
            }
            Decl::Test(t) => {
                assert!(inside(t.name.span) && inside(t.key));
                assert!(t.target.iter().all(|id| inside(id.span)));
                assert!(inside(t.expect.value.span()));
            }
        }
    }
    while let Some(item) = items.pop() {
        match item {
            Item::Group(group) => {
                assert!(inside(group.header) && inside(group.span));
                assert!(group.title.as_ref().is_none_or(|t| inside(t.span())));
                assert!(group.alias.as_ref().is_none_or(|a| inside(a.span)));
                for prefix in &group.prefixes {
                    assert!(inside(prefix.span()) && prefix.span().end <= group.header.start);
                    if let Property::Hook { body, .. } = &prefix.property {
                        items.extend(&body.items);
                    }
                }
                for part in &group.parts {
                    match part {
                        GroupPart::Property(p) => {
                            assert!(inside(p.span()));
                            if let Property::Hook { body, .. } = p.as_ref() {
                                items.extend(&body.items);
                            }
                        }
                        GroupPart::Handler(h) => items.extend(&h.body.items),
                        GroupPart::Defaults(d) => assert!(inside(d.header)),
                        GroupPart::Steps(body) => items.extend(&body.items),
                        GroupPart::Values(v) => assert!(inside(v.span)),
                        GroupPart::Sessions(header, entries) => {
                            assert!(inside(*header) && entries.iter().all(session));
                        }
                        GroupPart::On(on) => assert!(inside(on.key) && inside(on.value.span())),
                    }
                }
            }
            Item::Match(step) => {
                assert!(inside(step.span) && inside(step.header) && inside(step.subject.span()));
                assert!(step.alias.as_ref().is_none_or(|a| inside(a.span)));
                for case in &step.cases {
                    assert!(inside(case.span) && inside(case.head.span));
                    for pattern in &case.head.patterns {
                        assert!(inside(pattern.literal.span()));
                        assert!(pattern.minus.is_none_or(inside));
                    }
                    assert!(case.output.as_ref().is_none_or(|o| inside(o.span)));
                    items.extend(&case.items);
                }
            }
            Item::Values(values) => assert!(inside(values.span)),
            Item::Invoke(invoke) => {
                assert!(inside(invoke.span));
                for prefix in &invoke.prefixes {
                    assert!(inside(prefix.span()) && prefix.span().end <= invoke.span.start);
                    if let Property::Hook { body, .. } = &prefix.property {
                        items.extend(&body.items);
                    }
                }
                for prop in &invoke.props {
                    assert!(inside(prop.span()));
                    if let Property::Hook { body, .. } = prop {
                        assert!(inside(body.header));
                        items.extend(&body.items);
                    }
                }
            }
        }
    }
    let offsets: Vec<u32> = parsed
        .diagnostics
        .iter()
        .map(|d| d.position.offset)
        .collect();
    assert!(offsets.is_sorted());
    for diagnostic in &parsed.diagnostics {
        let _ = diagnostic.render(std::slice::from_ref(&parsed.source), true);
    }
});
