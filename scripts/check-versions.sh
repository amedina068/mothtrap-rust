#!/usr/bin/env bash
# Checks that the versions agree.
#
#   scripts/check-versions.sh          # CI
#   scripts/check-versions.sh 0.1.0    # release: the version of the tag
#
# - RUST_TOOLCHAIN in ci.yml and in release.yml, and the channel of
#   rust-toolchain.toml.
# - The major and minor version of MSRV_TOOLCHAIN in ci.yml, and rust-version
#   in Cargo.toml.
# - CHANGELOG.md has an Unreleased section.
# - With a version: Cargo.toml has it, and CHANGELOG.md has a section with a
#   date for it.
set -euo pipefail
cd "$(dirname "$0")/.."

value() {
    # The quoted value of a line `KEY: "x"` or `KEY = "x"`.
    sed -n "s/^ *$1 *[:=] *\"\(.*\)\"$/\1/p" "$2" | head -n 1
}

failed=0
fail() {
    echo "$1" >&2
    failed=1
}

ci=$(value RUST_TOOLCHAIN .github/workflows/ci.yml)
release=$(value RUST_TOOLCHAIN .github/workflows/release.yml)
msrv=$(value MSRV_TOOLCHAIN .github/workflows/ci.yml)
toolchain=$(value channel rust-toolchain.toml)
minimum=$(value rust-version Cargo.toml)
version=$(value version Cargo.toml)

for name in ci release msrv toolchain minimum version; do
    [ -n "${!name}" ] || fail "The script cannot read the version \"$name\"."
done
[ "$ci" = "$toolchain" ] || fail "ci.yml has the toolchain $ci, but rust-toolchain.toml has $toolchain."
[ "$release" = "$toolchain" ] || fail "release.yml has the toolchain $release, but rust-toolchain.toml has $toolchain."
[ "${msrv%.*}" = "$minimum" ] || fail "ci.yml has the MSRV $msrv, but Cargo.toml has $minimum."
grep -qF '## [Unreleased]' CHANGELOG.md || fail "CHANGELOG.md has no section ## [Unreleased]."

if [ $# -gt 0 ]; then
    wanted=${1#v}
    [ "$wanted" = "$version" ] || fail "The tag has the version $wanted, but Cargo.toml has $version."
    grep -Eq "^## \[${wanted//./\\.}\] - [0-9]{4}-[0-9]{2}-[0-9]{2}$" CHANGELOG.md ||
        fail "CHANGELOG.md has no section ## [$wanted] - YYYY-MM-DD."
fi

if [ "$failed" = 0 ]; then
    echo "The versions agree: mothtrap $version, Rust $toolchain (checks), Rust $msrv (MSRV)."
fi
exit "$failed"
