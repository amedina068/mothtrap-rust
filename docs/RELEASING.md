# Releasing mothtrap-rust

`release.yml` publishes the crate `mothtrap` to crates.io from a tag `vX.Y.Z` on `main`.

CAUTION: The publish starts when the checks are green. A version on crates.io stays there: `cargo yank` hides it, and nobody can delete it. Push a tag only when you want the release.

## Make a release

1. Make sure that CI and Contract are green on `main`.
2. In a pull request, change `version` in `Cargo.toml`. Then run `cargo check` here and in `contract/drivers/rust-plain`, so that both `Cargo.lock` files have the new version.
3. In the same pull request, move the `Unreleased` entries of `CHANGELOG.md` to a new section `## [x.y.z] - YYYY-MM-DD`. Keep an empty `## [Unreleased]` section above it.
4. If the release starts a new `0.x` line, update the support table of `README.md`.
5. Run `scripts/check-versions.sh x.y.z`.
6. Merge the pull request.
7. Tag the merge commit on `main` and push the tag:

   ```sh
   git tag vX.Y.Z
   git push origin vX.Y.Z
   ```

8. Make sure that `release.yml` is green. Its jobs run in this order:
   1. `version` checks the tag, `Cargo.toml` and the changelog.
   2. `ci` and `contract` run all the checks and tests.
   3. `publish` builds the package and sends it to crates.io. It runs only when the repository variable `CRATES_PUBLISH_READY` is `true`.
9. Make a GitHub release for the tag. Copy the section of the changelog into it.
10. Install the new version in a new project:

    ```sh
    cargo new /tmp/mothtrap-check && cd /tmp/mothtrap-check
    cargo add mothtrap@X.Y.Z && cargo check
    ```

11. Make sure that [docs.rs](https://docs.rs/mothtrap) built the docs.

A version with a suffix, for example `v0.2.0-beta.1`, is a pre-release. `cargo add mothtrap` does not select it.

## The minimum Rust version

`rust-version` in `Cargo.toml` and `MSRV_TOOLCHAIN` in `ci.yml` have the same version. An increase needs a minor release and an entry in the changelog.

## The protocol tag

`.protocol-ref` has the tag of [mothtrap-protocol](https://github.com/amedina068/mothtrap-protocol) that the contract suite uses. To use a new tag, change this file in a pull request.

## The rules of the scrubber

`src/scrub/` is a copy of the scrub modules of the server. `src/scrub/mod.rs` names the commit. When the rules of the server change, copy the change and the files of `tests/fixtures/`.

## The crates.io setup

The repo has no crates.io token: the publish job gets a short-lived token through OIDC. crates.io accepts a trusted publisher only for a crate that exists. So the owner does these steps one time:

1. Publish version 0.1.0 from a computer with `cargo login` and `cargo publish`.
2. On crates.io, open the settings of the crate `mothtrap` and add a trusted publisher: owner `amedina068`, repository `mothtrap-rust`, workflow `release.yml`, environment `crates-io`.
3. In the GitHub repo, make the environment `crates-io`. Add a required reviewer if you want an approval before each publish.
4. Set the repository variable `CRATES_PUBLISH_READY` to `true`.
5. Remove the token of step 1 from crates.io.

With another value of the variable, a tag runs the checks and publishes nothing.
