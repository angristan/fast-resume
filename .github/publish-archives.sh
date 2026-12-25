#!/usr/bin/env bash
set -euo pipefail

assets=$(gh api "repos/$GITHUB_REPOSITORY/releases/tags/v$VERSION" --jq '.assets')
for file in dist/*.tar.gz; do
  name=${file##*/}
  if jq -e --arg name "$name" 'any(.[]; .name == $name)' <<< "$assets" >/dev/null; then
    digest=$(jq -r --arg name "$name" '.[] | select(.name == $name) | .digest' <<< "$assets")
    echo "${digest#sha256:}  $file" | sha256sum --check
  else
    gh release upload "v$VERSION" "$file" --repo "$GITHUB_REPOSITORY"
  fi
done
