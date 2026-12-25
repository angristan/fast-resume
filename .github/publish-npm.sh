#!/usr/bin/env bash
set -euo pipefail
version=$1
registry=https://registry.npmjs.org/fast-resume

# A successful npm publish can precede public availability by several minutes.
# The launcher uses exact aliases, so wait for all four versions to resolve.
publish() {
  local file=$1 tag=$2 name integrity current
  name=${file#dist/fast-resume-}
  name=${name%.tgz}
  integrity="sha512-$(openssl dgst -sha512 -binary "$file" | openssl base64 -A)"
  current=$(jq -r --arg name "$name" '.versions[$name].dist.integrity // ""' <<< "$metadata")
  if [[ -z "$current" ]]; then
    # Re-running only this job reuses the original bundle job's outputs.
    test "$(gh api "repos/$GITHUB_REPOSITORY/releases/latest" --jq .tag_name)" = "v$version"
    npm publish "./$file" --access public --provenance --tag "$tag"
  elif [[ "$current" != "$integrity" ]]; then
    echo "Published fast-resume@$name differs from $file" >&2
    exit 1
  fi
  expected=$(jq --arg name "$name" --arg integrity "$integrity" '.[$name] = $integrity' <<< "$expected")
}

metadata=$(curl -fsS "$registry")
expected='{}'
for file in "dist/fast-resume-$version-"*.tgz; do
  publish "$file" native
done

for attempt in {1..30}; do
  metadata=$(curl -fsS "$registry")
  if jq -e --argjson expected "$expected" '
    .versions as $versions | ($expected | length == 4) and
    ($expected | to_entries | all(.[]; $versions[.key].dist.integrity == .value))
  ' <<< "$metadata" >/dev/null; then
    publish "dist/fast-resume-$version.tgz" latest
    exit 0
  fi
  echo "Waiting for native packages ($attempt/30)"
  sleep 10
done
echo "Native packages unavailable or integrity mismatch; withholding launcher" >&2
exit 1
