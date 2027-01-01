# AGENTS.md

This repository is the runcil command, written in Rust. The specification in
[rnclang/rnclang](https://github.com/rnclang/rnclang) decides what Runcil means. These are the rules
for every change, for people and for coding agents.

## Where work happens

Work on a branch that starts at `origin/master`, in a linked worktree when
several changes are in progress. Do not touch changes that are not yours.
`master` accepts only squash merges of pull requests.

## Before the change

Read and apply [Runcil design principles](API_DESIGN.md) before planning,
implementing, or reviewing any change. That document is part of these
instructions. Treat violations as blocking review findings.

1. Find the nearest implementation, its caller, and its tests.
2. Every pull request closes at least one existing issue. Open an issue before
   a change that alters behavior.
3. Make the smallest complete change. Fix the cause instead of weakening a
   check or an assertion.

## The language

- The specification decides. If the code has to differ, propose the change in
  rnclang/rnclang first and link it from the pull request.
- The conformance cases of the specification are the shared tests of every
  implementation.
- The files of the specification are in `rnclang/`, which is downloaded and
  is not in git. `spec.lock` pins a commit of rnclang/rnclang and the SHA-256
  of every file. `cargo build` fetches the files by itself, and
  `cargo xtask spec` does it alone. A file that an issue calls
  `spec/diagnostics.yaml` or `conformance/syntax/...` is
  `rnclang/spec/diagnostics.yaml` or `rnclang/conformance/syntax/...` here.
  Build scripts find the files with `rcl_spec::for_build()`, and tests with
  `rcl_spec::dir()`. Do not edit the files in `rnclang/`: the next build
  restores them.
- A change of the pin is a pull request that changes `spec.lock`, written by
  `cargo xtask spec update <tag, branch or commit>`, together with the code
  that the new files need. `cargo xtask spec check` verifies the lock.
  Run `python3 tests/coverage/snapshot.py rnclang --check` with PyYAML.
  Review additions as described in [the release checks](docs/conformance.md).
  Keep the original inventory unchanged.
- `RUNCIL_SPEC_DIR` points the build at another directory, such as a checkout
  of the specification, without verification. `RUNCIL_OFFLINE=1` turns
  downloads off. The archives are cached in `~/.cache/rnclang/spec/`.

## Packs and kits

- `toolchain.lock` names the archives of the packs and kits that `runcil`
  accepts, each by its SHA-256, and the build compiles it in.
  `cargo xtask lock --runtime <tag> --kits <tag>` writes it from a release of
  the runtime and a release of the kits, and refuses parts that do not belong
  together. `cargo xtask lock --from <dir>` writes it from archives on the
  disk.
- To work on the runtime and on this repository side by side, set
  `RUNCIL_TOOLCHAIN` to directories with unpacked packs and kits, separated
  by `:`, such as `target/packs` of the runtime. These parts are used first
  and are not verified, and `runcil` warns about them. A `runcil` built with
  `RUNCIL_RELEASE=1` refuses the variable.
- `cargo xtask kit --host <triple>` builds the kit of a host from the Rust
  release of `rust-toolchain.toml` into `target/kits/`, so
  `RUNCIL_TOOLCHAIN=target/kits:<runtime>/target/packs` gives a build both
  parts. It needs `tar` with xz and `zstd`.
- The workflow `Kits` builds the kits of all hosts when a change touches what
  a kit is made of. A tag `kit-<rust version>` publishes them, once for each
  Rust release.
- `cargo xtask release --target <os/arch>` builds the files of a release for
  one system from the parts of `toolchain.lock`. The workflow `Release` does
  it for all four, and a tag `v*` publishes them. To rehearse it on a pull
  request, give the pull request the label `release`.

## Rust code

- The toolchain is pinned once, in `rust-toolchain.toml`, to the release of
  rnclang/runtime.
- The runtime is no dependency of this workspace: `runcil` builds programs
  from packs and does not load the runtime. Two crates of rnclang/runtime are
  used as git dependencies with a fixed `rev`: `rcl-spec`, a build tool, and
  later `rcl-value`, with which the checker folds constants.
- `rcl-plan` depends on no crate of the workspace but `rcl-diag`, and no crate
  depends on `rcl-rt`, `llvm-sys` or `inkwell`. The test `xtask/tests/graph.rs`
  checks this.
- `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` pass. An
  `#[allow(...)]` names the lint and says why in a comment.
- Every crate and every public item has a doc comment.
- `unsafe` stays in the modules that need it, and every `unsafe` block has a
  `// SAFETY:` comment.
- Change dependencies with `cargo add` or `cargo update`, and commit
  `Cargo.lock`.
- Pin `rcl-spec`, `rcl-value` and the runtime pack to one runtime commit.
  Update the CI runtime revision, LLVM fixture and generated output in the
  same pull request. Renovate excludes the two crates because it cannot
  update the pack and its generated files on its own.

## Tests

- A bug fix has a regression test that fails without the fix.
- Tests are black-box by default and use table rows that hold data.
- Run the checks of CI before a pull request.

## Text

Use plain American English in code, comments, documentation, issues, and pull
requests: short sentences, concrete nouns, active voice. Update the
documentation in the same change when behavior changes.

## Pull request descriptions

Use [the template](.github/pull_request_template.md), keep its headings, and
start with `Summary`. Describe the complete difference to `master`. Say which
checks passed, failed, or did not run.

### Before and after diagram

Every pull request has a simple fenced Mermaid diagram in `Expected outcome`
with the parts `Before` and `After (with this PR)`, showing the same scenario.
For internal changes, show what changes for a contributor.
