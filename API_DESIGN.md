# Runcil design principles

## Language and public API design

- Design Runcil as an independent language with its own coherent abstractions.
  Compatibility with Ansible and other tools must not dictate its syntax, semantics, or
  public API.
- Every addition to the language or standard library must have a clear justification
  independent of the external tool that motivated it.
- Prefer existing language constructs and library operations. Introduce new syntax only
  when existing constructs cannot express the intended behavior naturally.
- Keep the language core small. Implement functionality in the standard library whenever
  possible.
- Keep generic operations portable. Platform-specific, provider-specific, and
  backend-specific behavior belongs in the corresponding specialized modules.
- Introduce options into generic operations only when their semantics can be defined
  consistently across supported implementations. Document how unsupported capabilities
  are handled.
- Choose names that communicate user intent. Avoid exposing implementation details,
  internal terminology, and historical conventions inherited from external tools.
- Keep independent behaviors and permissions independently configurable. Enabling one
  capability must not implicitly grant unrelated permissions.
- Backward compatibility is not required. Any change to existing defaults or observable
  behavior requires explicit justification and regression tests.

## Compiled programs

- A compiled program must omit every runtime component that it provably cannot use.
  Apply this rule to all subsystems, including the code and data they bring in.
- Consider every supported way to use the artifact. Keep a dependency if any reachable
  step, entry point or launch option can need it. Preserve behavior when the choice
  depends on input that becomes known only at run time.
- For each new optional component, test a program that needs it and one that cannot
  use it. Check what survived the final link and run both programs in each supported
  link mode. A size limit alone cannot prove that a component is absent.

## Compatibility and conversion

- Compatibility layers are responsible for translating external concepts into idiomatic
  Runcil.
- Do not replicate an external tool's API, naming conventions, parameter structure, or
  implementation quirks merely to simplify conversion.
- Prefer composing existing Runcil operations over introducing new public API elements
  solely for conversion.
- Preserve the observable behavior, permissions, side effects, and idempotency of the
  original operation.
- When faithful conversion is impossible, report the limitation explicitly. Never
  silently discard arguments, broaden permissions, or approximate behavior in a way that
  changes the intended outcome.
- Treat missing functionality discovered through compatibility work as a separate design
  problem. Evaluate its usefulness to native Runcil users before extending the public
  API.

## Design review requirements

Before introducing or extending any public API, answer all six questions in the pull
request.

1. Would we introduce this feature if Ansible or the originating external tool did not
   exist?
2. Does it belong in the language core, the generic standard library, a specialized
   module, or the compatibility layer?
3. Can existing operations express the same behavior through composition?
4. Is the proposed API intuitive to someone unfamiliar with the originating external
   tool?
5. Are its semantics consistent across supported platforms and backends?
6. Does it introduce any implicit permissions, unexpected side effects, or changes to
   existing defaults or observable behavior?

Changes to public behavior must include the corresponding specification, implementation,
documentation, and conformance tests where applicable.

**Violations of these design principles are blocking review findings and must be
resolved before merging. Passing tests and achieving compatibility with an external tool
are insufficient grounds for accepting a poorly designed public API.**
