#!/usr/bin/env bash
# Copyright (c) 2025 Erick Bourgeois, firestoned
# SPDX-License-Identifier: Apache-2.0
#
# Load a local Docker image into a kind cluster.
#
# Usage: scripts/kind-load-image.sh <image> <kind-cluster-name>
#
# Every `kind load` in this repo goes through here.
#
# 1. `kind load docker-image` first. It works for images built locally for one
#    platform, which is what the e2e suites load.
# 2. If that fails, import only the node's platform. With Docker's containerd
#    image store (Docker 29 on current GitHub runners), a pulled multi-platform
#    image keeps every platform in its index but only the pulled platform's
#    layers, and a BuildKit image can carry attestation manifests. kind imports
#    with `ctr images import --all-platforms`, so it fails on either:
#      ctr: content digest sha256:...: not found
#      ctr: mismatched image rootfs and manifest layers
#    (kind issue #3795, unfixed through kind v0.33). The fallback runs the same
#    import kind does on every node, but with `--platform <node platform>`:
#    other platforms and attestations (platform unknown/unknown) are skipped.

set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "usage: $0 <image> <kind-cluster-name>" >&2
  exit 2
fi

image="$1"
cluster="$2"

if kind load docker-image "${image}" --name "${cluster}"; then
  exit 0
fi

echo "kind load docker-image failed for ${image}; importing the node platform only" >&2

# kind nodes run on the Docker host, so the daemon's platform is the node's.
node_platform="$(docker version --format '{{.Server.Os}}/{{.Server.Arch}}')"
archive="$(mktemp "${TMPDIR:-/tmp}/kind-load-image.XXXXXX")"
trap 'rm -f "${archive}"' EXIT

# Docker 28+ can save one platform; older Docker saves the whole image.
if ! docker image save --platform "${node_platform}" -o "${archive}" "${image}" 2>/dev/null; then
  docker image save -o "${archive}" "${image}"
fi

nodes="$(kind get nodes --name "${cluster}")"
if [[ -z "${nodes}" ]]; then
  echo "kind cluster ${cluster} has no nodes" >&2
  exit 1
fi

for node in ${nodes}; do
  docker exec -i "${node}" ctr --namespace=k8s.io images import \
    --digests --snapshotter=overlayfs --platform "${node_platform}" - < "${archive}"
done
