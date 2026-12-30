#!/bin/sh
# Exercise a prebuilt fr-blood package using only synthetic sessions.
set -eu

fail() {
    echo "check-binary: $*" >&2
    exit 1
}

case "$#:${2-}" in
    1:|2:--full) ;;
    *) fail "usage: $0 /path/to/fr-blood [--full]" ;;
esac
case "$1" in
    /*) fr=$1 ;;
    *) fr=$PWD/$1 ;;
esac
[ -f "$fr" ] && [ -x "$fr" ] || fail "expected an executable: $fr"
scripts=$(CDPATH='' cd -P "$(dirname "$0")" && pwd -P)
os=$(uname -s)
if [ "$os" = Darwin ]; then
    version=$(sw_vers -productVersion)
    [ "${version%%.*}" -ge 15 ] || fail "macOS 15 or newer required"
    format=$(file -Lb "$fr")
    case "$format" in
        *x86_64*arm64*|*arm64*x86_64*) ;;
        *) fail "expected a universal executable for Apple Silicon and Intel" ;;
    esac
    codesign --verify --strict --all-architectures "$fr"
fi

umask 077
scratch=$(mktemp -d /tmp/fr-blood.XXXXXXXX)
trap 'rm -rf -- "$scratch"' EXIT
trap 'exit 1' HUP INT TERM
cd -P "$scratch"
work=$(pwd -P)
mkdir home tmp
isolated() {
    env -i HOME="$work/home" TMPDIR="$work/tmp" TZ=UTC PATH=/nonexistent "$@" </dev/null
}

# Only the timestamp varies. Compare the entire JSON response without
# requiring a JSON parser or accepting extra diagnostics on stdout.
expect_page() {
    actual=$(printf '%s\n' "$page" | sed -E 's/[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z/<time>/')
    expected=$(printf '{"schema_version":1,"sessions":[%s],"meta":{"state":"complete","total":%s,"offset":0,"limit":50,"returned":%s,"next_offset":null}}' "$2" "$1" "$1")
    [ "$actual" = "$expected" ] || fail "$3"
}

page=$(isolated "$fr" --demo --json tokem)
id=00000000-0000-4000-8000-000000000001
demo='{"id":"'$id'","agent":"codex","title":"Review authentication","directory":"/repo/api",'
demo=$demo'"timestamp":"<time>","message_count":1,"resume_command":["codex","resume","'$id'"]}'
expect_page 1 "$demo" "expected the demo typo search to return one Codex session"
echo "PASS: $os $(uname -m) demo search"

mkdir -p home/.claude/projects/project
file=home/.claude/projects/project/example.jsonl
cat >"$file" <<'JSONL'
{"type":"user","cwd":"/repo/web","message":{"content":"Fix layout"}}
{"type":"assistant","message":{"content":"Fixed the navbar"}}
JSONL
search() {
    isolated "$fr" --json -a claude "$@" navbar
}
page=$(search)
row='{"id":"example","agent":"claude","title":"Fix layout","directory":"/repo/web",'
row=$row'"timestamp":"<time>","message_count":2,"resume_command":["claude","--resume","example"]}'
expect_page 1 "$row" "the synthetic assistant reply was not indexed"
printf '{' >>"$file"
partial=$(search)
[ "$partial" = "$page" ] || fail "an incomplete write changed the cached result"
rm "$file"
cached=$(search --no-refresh)
[ "$cached" = "$page" ] || fail "could not reopen the saved index"
page=$(search)
expect_page 0 "" "a complete refresh did not remove the deleted session"
echo "PASS: indexing, incomplete write, cache reopen and deletion"
[ "${2-}" = --full ] || exit 0

python=$(command -v python3) || fail "the full suite requires Python 3.9+"
if [ "$os" = Darwin ] && [ "$python" = /usr/bin/python3 ]; then
    xcode-select -p >/dev/null 2>&1 || fail "no active Python 3; the short checks run without it"
    python=$(xcrun --find python3)
fi
run() {
    isolated "$python" -ISB -X utf8 "$@"
}
run -c 'import sys, sqlite3
if sys.version_info < (3, 9) or sqlite3.sqlite_version_info < (3, 25):
    sys.exit("The full suite requires Python 3.9+ with SQLite 3.25+")'
for test in compare persistent strict_transcript adapter_integrity database_integrity; do
    run "$scripts/$test.py" "$fr"
done
run "$scripts/interactive.py" "$fr" --artwork
run "$scripts/preview_test.py" "$fr"
if [ "$os" = Linux ]; then
    run "$scripts/progressive.py" "$fr"
fi
echo "PASS: integration suite"
