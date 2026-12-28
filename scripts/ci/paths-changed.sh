#!/usr/bin/env bash
# Writes run=true or run=false to GITHUB_OUTPUT: whether a pull request changes a file that matches
# one of the patterns given (`*` also matches `/`). A `paths:` filter cannot be relied on for this:
# GitHub reads a limited number of changed files, and a release train has more.
#
# run=true without looking: any other event, a release train's own pull request (head release/*
# into experimental or main), and a diff that cannot be read.
# Needs HEAD to be the pull request's merge commit, checked out with fetch-depth: 2.
# Reads EVENT_NAME, BASE_REF and HEAD_REF.
set -euo pipefail

run=false
if [[ ${EVENT_NAME:-} != pull_request ]] ||
  [[ ${HEAD_REF:-} == release/* && (${BASE_REF:-} == experimental || ${BASE_REF:-} == main) ]] ||
  ! files="$(git diff --no-renames --name-only HEAD^1 HEAD)"; then
  run=true
else
  while IFS= read -r file; do
    for pattern in "$@"; do
      # shellcheck disable=SC2053 # the pattern is a glob on purpose
      if [[ $file == $pattern ]]; then run=true; fi
    done
  done <<< "$files"
fi
echo "run=$run" >> "${GITHUB_OUTPUT:-/dev/stdout}"
