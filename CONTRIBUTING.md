# Contributing

Send an issue about this SDK to this repo. Send an issue about the protocol to [mothtrap-protocol](https://github.com/amedina068/mothtrap-protocol).

Do not open a public issue for a security problem. [SECURITY.md](SECURITY.md) has the steps for a private report.

## Setup

You need [rustup](https://rustup.rs), a C compiler, Node 22.12 or later, and git. `rust-toolchain.toml` selects the version of Rust.

```sh
git clone https://github.com/amedina068/mothtrap-rust.git
cd mothtrap-rust
cargo test --all-features
scripts/fetch-protocol.sh
```

`scripts/fetch-protocol.sh` clones the mothtrap-protocol tag of `.protocol-ref` into `.mothtrap-protocol/`. The contract suite uses its reference server.

## Checks

CI runs these checks. Run them before you open a pull request:

| Check | Command |
|---|---|
| Tests | `cargo test` and `cargo test --all-features` |
| Format | `cargo fmt --check` |
| Lint | `cargo clippy --all-targets -- -D warnings`, and the same with `--all-features` |
| Docs | `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features` |
| Minimum Rust version | `cargo +1.88.0 check --all-features` |
| Licenses, sources and advisories | `cargo deny --all-features check` |
| Package | `cargo publish --dry-run` |
| Versions and changelog | `scripts/check-versions.sh` |
| Pinned actions | `scripts/check-action-pins.sh` |
| Contract suite | `node .mothtrap-protocol/contract/runner/run.mjs --root .` |

CI also runs the tests with each feature alone.

## Rules of the SDK

- The SDK obeys [`PROTOCOL.md`](https://github.com/amedina068/mothtrap-protocol/blob/main/protocol/PROTOCOL.md).
- It never panics into the app, and it never blocks the app for the network. The code of the app runs in `busy::guarded`.
- It has no `unsafe` code.
- The core has few dependencies, and none of them is an async runtime. An integration has a feature, and the feature is off by default.
- No feature of a dependency can change the app, for example `preserve_order` of `serde_json`.
- `src/scrub/` is a copy of the rules of the server. Change a rule in the server first.

## Pull requests

- Make one fix or one feature in each pull request.
- Add tests for each change.
- Add an entry to the `Unreleased` section of `CHANGELOG.md` for each change that a user can see.
- Write the docs with short sentences and active voice. The tests compile each Rust example of `README.md` and of `docs/integrations.md`.
- Use conventional commits, for example `fix(transport): read Retry-After as an HTTP date`.
- Pin each GitHub Action to a full commit SHA, with the version in a comment.

[docs/RELEASING.md](docs/RELEASING.md) has the release steps.
