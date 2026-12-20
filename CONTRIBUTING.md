# Contributing to runcil

Thanks for your interest in Runcil. This page covers questions, issues, and
pull requests. [AGENTS.md](AGENTS.md) has the rules for every change.

## Code of Conduct

Participation is covered by the [Code of Conduct](CODE_OF_CONDUCT.md).

## Ways to contribute

- Ask questions and discuss ideas in [Discussions](https://github.com/rnclang/runcil/discussions).
- Report bugs and request features in [Issues](https://github.com/rnclang/runcil/issues). The issue
  forms ask for what is needed.
- Improve the documentation.
- Submit pull requests for fixes and features.

## Pull requests

- Create a branch from `master`.
- Every pull request closes at least one existing issue.
- Keep pull requests small and focused, with tests and documentation.
- Use the [pull request template](.github/pull_request_template.md).
- A pull request must pass all checks, and its review conversations must be
  resolved.

## Development

The Rust toolchain is pinned in `rust-toolchain.toml`; rustup installs it on
the first `cargo` command. The first build downloads the files of the
specification that `spec.lock` pins into `rnclang/`, with `curl` and `tar`.

```sh
cargo xtask spec
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo deny check
```

The lexer, the parser and the formatter have fuzz targets. They need
[cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) and a nightly toolchain:

```sh
cargo +nightly fuzz run lex -- -max_total_time=600
cargo +nightly fuzz run parse -- -max_total_time=600 -timeout=10
cargo +nightly fuzz run format -- -max_total_time=600 -timeout=10
```

## Commit messages

Use the form `type: summary` in the imperative, such as
`feat: build programs for linux/arm64` or `fix: keep the mode of a copied file`.

## Security

Report a vulnerability with a [private report](https://github.com/rnclang/runcil/security/advisories/new).
Do not open a public issue for it.

## License

By contributing, you agree that your contributions are licensed under the MIT
License of the project.
