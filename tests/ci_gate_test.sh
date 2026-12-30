#!/usr/bin/env bash
# Copyright (c) 2025 Erick Bourgeois, firestoned
# SPDX-License-Identifier: Apache-2.0
#
# Unit tests for scripts/ci-gate.sh (the "PR Checks Passed" decision).
# Run: make ci-gate-test

set -euo pipefail

script="$(cd "$(dirname "$0")/.." && pwd)/scripts/ci-gate.sh"
failures=0

# expect <want-exit> <event> <needs-json> <description>
expect() {
  local want="$1" event="$2" needs="$3" desc="$4" got=0
  NEEDS_JSON="${needs}" GITHUB_EVENT_NAME="${event}" "${script}" >/dev/null 2>&1 || got=$?
  if [[ "${got}" -ne "${want}" ]]; then
    echo "FAIL: ${desc} (want exit ${want}, got ${got})"
    failures=$((failures + 1))
    return
  fi
  echo "ok:   ${desc}"
}

ok='{"build":{"result":"success"},"build-extras":{"result":"success"},"docker":{"result":"skipped"}}'
extras_cancelled='{"build":{"result":"success"},"build-extras":{"result":"cancelled"}}'
extras_failed='{"build":{"result":"success"},"build-extras":{"result":"failure"}}'
other_cancelled='{"build":{"result":"cancelled"},"build-extras":{"result":"success"}}'
both_cancelled='{"build":{"result":"cancelled"},"build-extras":{"result":"cancelled"}}'
other_failed='{"clippy":{"result":"failure"},"build-extras":{"result":"cancelled"}}'

expect 0 pull_request "${ok}"               "all succeeded or skipped passes"
expect 0 pull_request "${extras_cancelled}" "PR: build-extras cancelled (no runner) passes"
expect 1 push         "${extras_cancelled}" "push: build-extras cancelled fails"
expect 1 release      "${extras_cancelled}" "release: build-extras cancelled fails"
expect 1 pull_request "${extras_failed}"    "PR: build-extras compile failure fails"
expect 1 pull_request "${other_cancelled}"  "PR: any other job cancelled fails"
expect 1 pull_request "${both_cancelled}"   "PR: other job cancelled alongside build-extras fails"
expect 1 pull_request "${other_failed}"     "PR: other job failed fails"
expect 2 pull_request ""                    "missing NEEDS_JSON is a usage error"
expect 2 pull_request "not json"            "malformed NEEDS_JSON is a usage error"

if [[ "${failures}" -ne 0 ]]; then
  echo "${failures} ci-gate test(s) failed"
  exit 1
fi
echo "all ci-gate tests passed"
