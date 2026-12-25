#!/usr/bin/env bash
# Exercise retry decisions with local fixtures. Never contact a registry.
set -euo pipefail
scripts=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
export GITHUB_REPOSITORY=example/project GITHUB_OUTPUT="$tmp/output" VERSION=1.2.3 COMMIT=''
export GITHUB_RUN_ID=123

gh() {
  case "$1 $2" in
    "api repos/example/project/releases/latest") echo "${LATEST:-v1.2.3}" ;;
    "api repos/example/project/git/ref/tags/v1.2.3") echo abc ;;
    "api repos/example/project/commits/abc") echo parent ;;
    "api repos/example/project/actions/artifacts?name=release-abc") cat artifacts ;;
    "api repos/example/project/actions/runs/42") cat run ;;
    "api repos/example/project/releases/tags/v1.2.3") cat assets ;;
    "release upload") echo "$*" >> uploads ;;
    *) echo "Unexpected gh call: $*" >&2; return 1 ;;
  esac
}
curl() { cat registry; }
npm() { echo "$*" >> publishes; }
sleep() { echo wait >> publishes; cp available registry; }
export -f gh curl npm sleep

reject() {
  if bash "$scripts/$1" "$VERSION" > /dev/null 2>&1; then
    echo "Expected $1 to fail: $2" >&2
    exit 1
  fi
}

echo '{"artifacts":[{"expired":false,"workflow_run":{"id":42,"head_sha":"parent","head_branch":"master","repository_id":1,"head_repository_id":1}}]}' > artifacts
echo '{"event":"workflow_dispatch","path":".github/workflows/workflow.yml","head_branch":"master","head_repository":{"full_name":"example/project"}}' > run
bash "$scripts/find-release.sh"
grep -qx 'run=42' output
grep -qx 'artifact=release-abc' output
sed -i 's/workflow_dispatch/pull_request/' run
reject find-release.sh "pull request artifact"
sed -i 's/pull_request/workflow_dispatch/' run
sed -i 's/"expired":false/"expired":true/' artifacts
reject find-release.sh "expired artifact"
VERSION=1.2.2 reject find-release.sh "stale version"

mkdir dist
for target in macos-arm64 macos-x86_64 linux-arm64 linux-x86_64; do
  echo "$target" > "dist/fast-resume-$VERSION-$target.tar.gz"
done
digest=$(sha256sum dist/*macos-arm64.tar.gz | cut -d' ' -f1)
echo "[{\"name\":\"fast-resume-$VERSION-macos-arm64.tar.gz\",\"digest\":\"sha256:$digest\"}]" > assets
bash "$scripts/publish-archives.sh"
test "$(wc -l < uploads)" -eq 3
if grep -Eq 'macos-arm64|clobber' uploads; then exit 1; fi
echo changed >> "dist/fast-resume-$VERSION-macos-arm64.tar.gz"
reject publish-archives.sh "archive digest mismatch"

echo '{"versions":{}}' > registry
for variant in darwin-arm64 darwin-x64 linux-arm64 linux-x64; do
  file="dist/fast-resume-$VERSION-$variant.tgz"
  echo "$variant" > "$file"
  digest=$(openssl dgst -sha512 -binary "$file" | openssl base64 -A)
  jq --arg key "$VERSION-$variant" --arg digest "sha512-$digest" \
    '.versions[$key].dist.integrity = $digest' registry > next
  mv next registry
done
echo launcher > "dist/fast-resume-$VERSION.tgz"
cp registry available
jq --arg key "$VERSION-linux-arm64" 'del(.versions[$key])' available > registry
bash "$scripts/publish-npm.sh" "$VERSION"
diff -u - publishes <<EOF
publish ./dist/fast-resume-$VERSION-linux-arm64.tgz --access public --provenance --tag native
wait
publish ./dist/fast-resume-$VERSION.tgz --access public --provenance --tag latest
EOF
LATEST=v1.2.4 reject publish-npm.sh "stale launcher retry"
echo changed >> "dist/fast-resume-$VERSION-linux-arm64.tgz"
reject publish-npm.sh "npm integrity mismatch"
test "$(wc -l < publishes)" -eq 3
