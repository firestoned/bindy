#!/usr/bin/env bash
# Copyright (c) 2025 Erick Bourgeois, firestoned
# SPDX-License-Identifier: Apache-2.0
#
# Refuse rebuild-release-images.yaml inputs outside its recovery scope.
#
# The workflow signs what it pushes under an identity `make verify-image`
# accepts, so its inputs bound what that identity can vouch for:
#   - TAGS: each one a release tag from v0.3.0 to v0.5.x that exists in this
#     repository (the images a registry cleanup removed). A current release,
#     a branch name or an invented tag is refused.
#   - ALIASES: a JSON object mapping one of TAGS to its own minor alias
#     (v0.5.2 -> v0.5). Anything else, such as `latest`, `v0` or a newer
#     minor, is refused.
#
# Usage: TAGS='v0.3.3 v0.5.2' ALIASES='{"v0.5.2":"v0.5"}' scripts/validate-rebuild-inputs.sh
# Set SKIP_TAG_LOOKUP=1 to skip the check that each tag exists (offline tests).

set -euo pipefail

readonly TAG_PATTERN='^v0\.[3-5]\.[0-9]+$'
readonly ALIAS_PATTERN='^v0\.[3-5]$'

TAGS="${TAGS:-}"
ALIASES="${ALIASES:-}"
[ -n "$ALIASES" ] || ALIASES='{}'

if [ -z "${TAGS// /}" ]; then
  echo "error: TAGS is empty" >&2
  exit 1
fi

for tag in $TAGS; do
  if ! [[ "$tag" =~ $TAG_PATTERN ]]; then
    echo "error: '$tag' is outside the recovery scope (v0.3.0 to v0.5.x release tags)" >&2
    exit 1
  fi
  if [ "${SKIP_TAG_LOOKUP:-0}" != "1" ] && ! git rev-parse -q --verify "refs/tags/$tag" >/dev/null; then
    echo "error: '$tag' is not a tag in this repository" >&2
    exit 1
  fi
done

if ! printf '%s' "$ALIASES" | jq -e 'type == "object"' >/dev/null 2>&1; then
  echo "error: ALIASES must be a JSON object" >&2
  exit 1
fi

while IFS=$'\t' read -r tag alias; do
  [ -n "$tag" ] || continue
  case " $TAGS " in
    *" $tag "*) ;;
    *) echo "error: alias given for '$tag', which is not being rebuilt" >&2; exit 1 ;;
  esac
  if ! [[ "$alias" =~ $ALIAS_PATTERN ]] || [ "$alias" != "${tag%.*}" ]; then
    echo "error: '$tag' may only alias its own minor (${tag%.*}), not '$alias'" >&2
    exit 1
  fi
done < <(printf '%s' "$ALIASES" | jq -r 'to_entries[] | [.key, (.value | tostring)] | @tsv')

echo "rebuild inputs accepted: $TAGS"
