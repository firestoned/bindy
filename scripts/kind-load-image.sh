#!/usr/bin/env bash
# Copyright (c) 2025 Erick Bourgeois, firestoned
# SPDX-License-Identifier: Apache-2.0
#
# Load a local Docker image into a kind cluster.
#
# Usage: scripts/kind-load-image.sh <image> <kind-cluster-name>
#
# Every `kind load` in this repo goes through here. With Docker's containerd
# image store (the default on current GitHub runners, Docker 29), a pulled
# multi-platform image keeps the index for every platform but the layers of
# only the one pulled. `kind load docker-image` imports with
# `ctr images import --all-platforms` and fails on the missing content:
#
#   ctr: content digest sha256:...: not found
#
# This is kind issue #3795, unfixed through kind v0.33. The workaround is the
# one kind documents (kind PR #4247): save only the node's platform and load
# that archive. Docker before 28 has no `docker image save --platform`; there
# the plain `kind load docker-image` is used, which works on the classic image
# store such Docker versions run.

set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "usage: $0 <image> <kind-cluster-name>" >&2
  exit 2
fi

image="$1"
cluster="$2"

# kind nodes run on the Docker host, so the daemon's platform is the node's.
node_platform="$(docker version --format '{{.Server.Os}}/{{.Server.Arch}}')"
archive="$(mktemp "${TMPDIR:-/tmp}/kind-load-image.XXXXXX")"
trap 'rm -f "${archive}"' EXIT

if docker image save --platform "${node_platform}" -o "${archive}" "${image}" 2>/dev/null; then
  kind load image-archive "${archive}" --name "${cluster}"
  exit 0
fi

echo "docker image save --platform unsupported; using kind load docker-image" >&2
kind load docker-image "${image}" --name "${cluster}"
