#!/usr/bin/env bash
# Copyright (c) 2025 Erick Bourgeois, firestoned
# SPDX-License-Identifier: Apache-2.0
#
# Decide the "PR Checks Passed" gate in build.yaml from its jobs' results.
#
# Inputs (environment):
#   NEEDS_JSON         ${{ toJSON(needs) }} of the gate job
#   GITHUB_EVENT_NAME  pull_request, push, release, ...
#
# Passes when every job succeeded or was skipped. Fails when one failed or was
# cancelled, with one exception: on a pull request, `build-extras` (the macOS
# and Windows builds) may be cancelled. GitHub cancels a job its hosted runner
# pool never picks up ("The job was not acquired by Runner of type hosted even
# after multiple attempts"), which happens to macOS often, and that is no
# reason to block a merge. A compile failure there still fails the gate, and
# push and release builds still require every platform: a release must build
# all of its assets.
#
# Exit: 0 pass, 1 fail, 2 usage error.

set -euo pipefail

readonly EXEMPT_JOB="build-extras"
readonly EXIT_FAIL=1
readonly EXIT_USAGE=2

if [[ -z "${NEEDS_JSON:-}" ]] || ! jq -e 'type == "object"' >/dev/null 2>&1 <<<"${NEEDS_JSON}"; then
  echo "ci-gate: NEEDS_JSON must be the gate job's toJSON(needs) object" >&2
  exit "${EXIT_USAGE}"
fi

event="${GITHUB_EVENT_NAME:-}"

echo "Job results:"
jq -r 'to_entries[] | "  \(.key): \(.value.result)"' <<<"${NEEDS_JSON}"

blocking="$(jq -r --arg event "${event}" --arg exempt "${EXEMPT_JOB}" '
  to_entries[]
  | select(
      .value.result == "failure"
      or (.value.result == "cancelled"
          and ($event != "pull_request" or .key != $exempt)))
  | .key' <<<"${NEEDS_JSON}")"

if [[ -n "${blocking}" ]]; then
  echo "One or more required PR checks did not pass: $(echo "${blocking}" | paste -sd, -)" >&2
  exit "${EXIT_FAIL}"
fi

if [[ "${event}" == "pull_request" ]] \
  && [[ "$(jq -r --arg exempt "${EXEMPT_JOB}" '.[$exempt].result // ""' <<<"${NEEDS_JSON}")" == "cancelled" ]]; then
  echo "::warning title=${EXEMPT_JOB} cancelled::macOS/Windows build was cancelled (usually no hosted runner was assigned); not blocking this PR. main and release builds still require it."
fi

echo "All required PR checks passed."
