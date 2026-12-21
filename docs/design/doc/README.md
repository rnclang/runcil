# A reference page from `##` comments

Design for [#91](https://github.com/rnclang/runcil/issues/91). This is a
proposal. The examples below show the intended output. The current CLI
does not yet accept `doc`.

**Start with Markdown and versioned JSON.** Markdown belongs alongside
the source and works in a repository viewer. Editors need stable
identifiers and typed facts, which JSON can carry without layout
conventions. Generate both from one checked model. Add offline HTML
once that model has fixtures. HTML gives readers navigation without
a Markdown renderer and needs separate accessibility and escaping tests.

## Worked examples

Each row describes one entry. Use its parent directory as the project
root. Both examples opt in to showing reviewed, public literal defaults
with `--show-defaults`. The two entries have been checked, built and
run independently of this proposed command.

| Inputs | Markdown | JSON v1 | Offline page |
| --- | --- | --- | --- |
| [Release directory](single/release.rcl) | [Page](single/reference.md) | [Data](single/reference.json) | [HTML](single/reference.html) |
| [Endpoint](project/main.rcl) with [a local template](project/lib.rcl) | [Page](project/reference.md) | [Data](project/reference.json) | [HTML](project/reference.html) |

The second page links `lib.address` to a single template signature.
Its parameters have no CLI flags. The library's test checks the
template but contributes no example text because it has no `##` comment.

## Command

```text
runcil doc [--format md|json|html] [--show-defaults] [-o path] [project options] [path...]
```

- Default to `md`, standard output and the current directory. Accept
  local files and directories. Recursively select regular `.rcl` files
  as entries, deduplicate logical paths and produce one document.
  Passing just `main.rcl` selects that entry. Passing its directory
  also selects `lib.rcl`. A library without a scenario has no usage line.
- Use the root, path restrictions and byte limits of `check`, including
  `--project-root`, `--max-file-size` and `--max-project-size`. Require
  one common project root. Resolve local imports under that root once.
  Do not fetch missing packages or follow directory symlinks.
- Collect and check all inputs before emitting a byte. Use stderr for
  ordinary check diagnostics. Return 0 for success, 2 for invalid options,
  an empty selection, inaccessible input or an output error, and 3 for
  syntax or check errors including an unresolved import. An incomplete
  file gets diagnostics and no partial page. A future editor service can
  expose partial data under a separate contract.
- `-o -` means stdout. For a file, stage the complete document beside
  it and install it only if the destination is absent. Reject existing
  files, links and directories, including inputs. Leave no temporary file
  on failure. No implicit overwrite or generated directory tree.

## Which facts to show

Each row defines a visibility rule. Retain the checked signature even
without prose. Omit an absent optional property in JSON and the
corresponding section in prose. An empty table cell displays an em dash.
The first version covers entries, imports, parameters, templates and
outputs. The remaining rows specify how to extend it without exposing
implementation details.

| Subject and source | Visibility and missing data | Markdown | JSON | HTML |
| --- | --- | --- | --- | --- |
| Scenario from logical file, first documentation block and CLI metadata | One section per selected file. Omit missing purpose and library usage | Heading, prose, usage | `entries[].id,path,doc,usage` | Section, heading, code |
| Direct import from resolved alias and path | Link referenced public declarations once. A private or transitive helper stays hidden. An explicitly selected file has its own section | Alias and local link | `imports[].alias,path,refs` | Fragment link |
| Parameter from declaration, checked type and CLI table | Always show name, type, required status and option when applicable. Distinguish a nullable value from a missing argument. Show positional only for eligible primary parameters | Row | `params[].id,name,type,option,required,positional,doc` | Term and definition |
| Constraints and defaults from declared syntax | Only declared constraints. A parameter with no default is required. Hide default source unless disclosure is allowed below | Code or “hidden” | `constraints`, `defaultSource` or `defaultRedacted: true` | Code or text |
| Output from the checker | Omit for no output. Use the public structural type for an anonymous record, never the compiler's internal name | Returns line | `output.type` | Paragraph |
| Template from checked declaration | Selected or referenced public templates. Show input names, types, defaults under the same policy and checked return type. Omit the body | Linked signature and rows | `templates[].id,path,name,doc,params,output` | Section and definition list |
| Record and field declarations, when supported | Show public type parameters, constraints, named fields in order, presence and embedded origin once. Omit inferred local declarations | Type and field rows | `types[].parameters,fields,embeddedFrom` | Linked field list |
| Resources and sections, later | Only documented public names, kinds and section inputs. Omit local values, contents and physical paths | Subheadings | `resources`, `sections` | Nested sections |
| Tests and examples, later | Only author-supplied documentation, scoped to a public target. No fixtures, results or inferred examples. Disambiguate repeated titles in source order | Example text | `examples[].title,doc` | Preformatted text |
| Operations, effects and failures | Omit from v1. A checked operation name proves a reference. Conditions and external state determine effects. Prerequisites, possible failures and guarantees need author text or an explicit contract | Purpose paragraph | `doc` | Paragraph |

## Attachment and reuse

[Language section 3.4](https://github.com/rnclang/rnclang/blob/master/spec/language.md#34-comments)
already defines consecutive documentation lines and the first block
followed by an empty line. Preserve that block as the file description.
Use the following clarifications for the remaining cases.

- Only whole lines beginning with `##` after indentation attach. A
  consecutive block binds to the immediately following declaration at
  the same indentation. A group header owns its own comment. A member
  takes only its own block. An ordinary `#`, a blank line or a different
  indentation breaks attachment. Ignore orphaned blocks and trailing
  comments. A physical blank after the first block has the file rule above.
- Remove exactly two markers and one optional space. Normalize line
  endings to LF. Preserve the rest, including a third `#`, paragraphs
  separated by a bare `##`, and literal code fences. An empty description
  is absent. Plain text keeps all three views consistent. Limited Markdown
  would require a shared grammar, sanitizer and plain-text fallback.
- The lexer already stores `Comment.doc`, `own_line`, `span` and the
  next token index. The syntax tree retains declarations and source spans.
  Today `rcl-check::doc_comment` walks preceding lines for scenario
  parameters, strips all leading hashes and does not check indentation.
  Move attachment into a shared syntax pass. Cover those differences
  in help tests before changing the current behavior.
- `rcl-check` builds `Plan.command_line` with the option spelling,
  primary flag, documentation and default source. The parameter variable
  supplies its type. `rcl-llvm` emits this metadata for the runtime help
  table. The two examples' help shows the parameter comments, defaults
  and positional status. It omits the file description.
- `rcl-project` keeps parsed modules private. Its check returns a plan
  and selected tests. Add a read-only projection of checked declarations,
  resolved references and attached text at that boundary. Share option
  spelling and eligibility with help through common fixtures. Keep file
  prose and hyperlinks out of native programs.

## Stability and disclosure

JSON v1 uses `version: 1`, `entries` and `templates`. Arrays are present
even when empty. Readers may ignore new optional fields. Changes of meaning
or kind require a new version. Sort entries by root-relative UTF-8 path
with `/` separators. Keep declarations in source order within a file and
deduplicate templates by defining file and name. Emit UTF-8, LF and one
final newline, with no build time, absolute root or machine data.

Start an ID with `d-` and encode the path, then append each kind and
name separated by `--`. Keep ASCII letters and digits, encoding every
other UTF-8 byte as `_HH` in uppercase hex. Thus punctuation cannot
produce an ambiguous separator. Nest parameter IDs under the owner.
For repeatable labels append the one-based occurrence among equal labels.
A reference contains the defining ID, independent of aliases or line numbers.

Run only loading and static checks. Preserve ordinary constant diagnostics.
Never bind arguments, evaluate defaults for display, render a template,
run a test, start a process or compile a program. Omit environment values,
host paths from the loader, embedded files, secret material and sensitive
source. By default a supplied default displays “hidden”. With
`--show-defaults`, show only literal source on ordinary parameters of the selected
entries, with no interpolation. The flag asserts that the author has reviewed these literals
for publication. Keep computed, imported, unknown, sensitive and secret
defaults hidden even with that option. Authors must
review public documentation and literal text before sharing it. A tool
cannot recognize every credential in a comment or string.

Escape prose and table pipes for Markdown. Use a code delimiter longer
than any backtick run in the value. Preserve comment line breaks without
allowing headings, raw HTML, active links or image loads from comments.
Serialize JSON strings with the standard encoder. For HTML, use text nodes or entity escaping,
quoted attributes, tool-generated IDs and local fragment links only.
Use a page title, one top heading, nested headings, navigation, visible
keyboard focus and wrapping text. No script, external fonts or network
requests. The sample pages work as local files.

## Review and verification

1. [Specify attachment and the command](https://github.com/rnclang/rnclang/issues/99).
   Cover blank lines, indentation, groups, a third hash, orphan comments,
   Unicode, primary parameters and agreement with program help. Settle
   whether public default disclosure merits a per-declaration opt-in.
2. [Implement Markdown and JSON](https://github.com/rnclang/runcil/issues/147)
   against the reviewed contract. Check both example projects, reversed
   input order, repeated imports, two checkout roots, malformed programs,
   unavailable imports, existing outputs and redaction. Include a scenario
   and test that would create a file if executed. Assert the file stays
   absent and that the command needs no kit or runtime pack.
3. [Add offline HTML](https://github.com/rnclang/runcil/issues/148).
   Check duplicate-looking IDs, quotes, table pipes, fences, raw tags and
   hostile URLs. Verify all fragments resolve, no resource loads occur and
   keyboard navigation still works in a narrow viewport.
