#!/usr/bin/env bash
# Resolve a version to the immutable bundle made by its original manual release.
set -euo pipefail

repo="repos/$GITHUB_REPOSITORY"
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Expected X.Y.Z" >&2; exit 1; }
# A stale retry must not move npm's latest tag or the Homebrew formula backwards.
test "$(gh api "$repo/releases/latest" --jq .tag_name)" = "v$VERSION"
commit=$(gh api "$repo/git/ref/tags/v$VERSION" --jq .object.sha)
artifact="release-$commit"

if [[ -n "$COMMIT" ]]; then
  test "$commit" = "$COMMIT"
  run=$GITHUB_RUN_ID
else
  # semantic-release creates one version commit on top of the dispatch SHA.
  # A pull request can upload an artifact with any name, so verify its source.
  parent=$(gh api "$repo/commits/$commit" --jq '.parents[0].sha')
  run=$(gh api "$repo/actions/artifacts?name=$artifact" |
    jq -er --arg parent "$parent" '
      [.artifacts[] | select(.expired == false) | .workflow_run |
       select(.head_sha == $parent and .head_branch == "master" and .head_repository_id == .repository_id)] |
      if length == 1 then .[0].id else error("Expected one unexpired release bundle") end')
  gh api "$repo/actions/runs/$run" | jq -e --arg repo "$GITHUB_REPOSITORY" '
    .event == "workflow_dispatch" and .path == ".github/workflows/workflow.yml" and
    .head_branch == "master" and .head_repository.full_name == $repo' >/dev/null
fi

echo "Using $artifact from run $run"
{
  echo "version=$VERSION"
  echo "artifact=$artifact"
  echo "run=$run"
} >> "$GITHUB_OUTPUT"
