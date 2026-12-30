#!/bin/sh
set -eu

fail() {
    echo "check-macos: $*" >&2
    exit 1
}

case "$#:${1-}" in
    0:|1:--rosetta) ;;
    *) fail "usage: $0 [--rosetta]" ;;
esac

[ "$(uname -s)" = Darwin ] && [ "$(uname -m)" = arm64 ] ||
    fail "use a native Apple Silicon shell"
version=$(sw_vers -productVersion)
[ "${version%%.*}" -ge 15 ] || fail "macOS 15 or newer required"
if ! command -v nix-build >/dev/null || ! command -v nix-instantiate >/dev/null; then
    fail "nix-build and nix-instantiate must be on PATH"
fi
[ "$(nix-instantiate --eval --expr 'builtins.currentSystem == "aarch64-darwin"')" = true ] ||
    fail "Nix must target aarch64-darwin"

CDPATH='' cd -P "$(dirname "$0")"
run_id=$(uuidgen)
build() {
    nix-build --no-out-link --max-silent-time 600 --option builders '' \
        --option allow-import-from-derivation false "$@"
}

echo "macOS $version: building and testing the Apple Silicon app"
build checks.nix --argstr runId "$run_id"
echo "PASS: arm64 build and integration checks"

echo "Cross-compiling the Intel app"
build default.nix --argstr target x86_64-darwin
echo "PASS: x86_64 build and Mach-O checks"

if [ "${1-}" = --rosetta ]; then
    build checks.nix --argstr runId "$run_id" --argstr target x86_64-darwin
    echo "PASS: x86_64 integration checks under Rosetta"
else
    echo "SKIP: Intel execution (use --rosetta if Rosetta is installed)"
fi
