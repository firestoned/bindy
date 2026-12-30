# Copyright (c) 2025 Erick Bourgeois, firestoned
# SPDX-License-Identifier: Apache-2.0

.PHONY: kind-kubeconfig kind-dump-diagnostics pin-release-images help install test lint format docker-build docker-push deploy clean kind-create kind-deploy kind-test kind-cleanup kind-create-scout kind-scout-cleanup docs docs-serve docs-rustdoc docs-clean crds crds-combined install-yaml scout-yaml admission-policies-yaml release-manifests integ-test-multi-tenancy sign-verify-install verify-image verify-binary sign-binary cargo-deny cargo-machete gitleaks gitleaks-install vexctl-install vex-validate security-scan-local security-scan-quick security-scan-full install-git-hooks admission-policies-install admission-policies-test admission-policies-uninstall regression-test regression-test-fresh tls-transport-test ci-e2e e2e-image e2e-image-load e2e-lifecycle e2e-idempotency e2e-restart e2e-rust e2e-multi-tenancy e2e-rndc-secretref e2e-regression e2e-zone-spread e2e-tls e2e-chaos e2e-chaos-full e2e-all e2e-clean calm-validate calm-docs calm-docs-check sbom-generate sbom-stage sbom-annotate sbom-check cbom-generate cbom-check cbom-stage provenance-subjects slsa-verifier-install verify-provenance verify-image-provenance verify-sbom-attestation image-digest-record image-digests-matrix ci-gate ci-gate-test

# Detect host architecture and derive the matching Linux cross-compilation target.
# `uname -m` reports arm64 on Apple Silicon macOS but aarch64 on Linux ARM, so
# both spellings must map to the aarch64 target.
# On Apple Silicon (arm64) / Linux ARM (aarch64) → aarch64-unknown-linux-gnu
# On Intel Mac / Linux x86_64 → x86_64-unknown-linux-gnu
HOST_ARCH          := $(shell uname -m)
HOST_OS            := $(shell uname -s)
ifneq (,$(filter arm64 aarch64,$(HOST_ARCH)))
  LINUX_TARGET     := aarch64-unknown-linux-gnu
  LINUX_LINKER     := aarch64-unknown-linux-gnu-gcc
else
  LINUX_TARGET     := x86_64-unknown-linux-gnu
  LINUX_LINKER     := x86_64-unknown-linux-gnu-gcc
endif
# Upper-cased, hyphen→underscore form used as the CARGO_TARGET_*_LINKER env var name
LINUX_TARGET_ENV   := $(shell echo $(LINUX_TARGET) | tr 'a-z-' 'A-Z_')
# The prefixed cross-linker (e.g. x86_64-unknown-linux-gnu-gcc) only exists when
# cross-compiling from macOS; it is installed via the homebrew
# macos-cross-toolchains. On a native Linux host, building for the matching
# *-unknown-linux-gnu target is NOT a cross build (cargo's default `cc` links it)
# and that prefixed linker is absent, so forcing it fails with "linker not found".
# Therefore only set the CARGO_TARGET_*_LINKER override on Darwin; leave cargo's
# default linker in place on Linux (e.g. the x86_64 CI runner).
ifeq ($(HOST_OS),Darwin)
  LINUX_LINKER_ENV := CARGO_TARGET_$(LINUX_TARGET_ENV)_LINKER=$(LINUX_LINKER)
endif
LINUX_BINARY       := target/$(LINUX_TARGET)/debug/bindy

DOCS_PORT ?= 8000

REGISTRY ?= ghcr.io
IMAGE_NAME ?= firestoned/bindy
IMAGE_REPOSITORY ?= firestoned/bindy
IMAGE_TAG ?= local-dev
NAMESPACE ?= bindy-system
KIND_CLUSTER ?= bindy
KIND_CONTEXT ?= "kind-$(KIND_CLUSTER)"
KIND_SCOUT_CLUSTER ?= scout
KIND_SCOUT_CONTEXT ?= "kind-$(KIND_SCOUT_CLUSTER)"

# Kind clusters keep their credentials in a dedicated kubeconfig, never in the
# file your shell's KUBECONFIG points at: `kind create cluster` merges into
# that file and switches its current context, which once put a kind context
# into a production kubeconfig. Use it yourself with
# `export KUBECONFIG=$(KIND_KUBECONFIG)` (or `--kubeconfig`).
# CI runners have no other kubeconfig to protect, and the e2e workflow's
# diagnostics steps call kubectl directly, so CI keeps the default path.
KIND_KUBECONFIG ?= $(if $(CI),$(HOME)/.kube/config,$(HOME)/.kube/kind-bindy.yaml)

# Every target that creates, loads into, tests against or deletes a kind
# cluster runs with KUBECONFIG pointed at KIND_KUBECONFIG; the scripts those
# recipes call (deploy/kind-*.sh, tests/*.sh) inherit it.
kind-% e2e-%: export KUBECONFIG = $(KIND_KUBECONFIG)
docker-build-kind docker-build-no-cache-kind regression-test regression-test-fresh \
zone-spread-test tls-transport-test ci-e2e: export KUBECONFIG = $(KIND_KUBECONFIG)

# Security tool versions
GITLEAKS_VERSION ?= 8.21.2
VEXCTL_VERSION ?= 0.3.0
TRIVY_VERSION ?= 0.69.3
SEMGREP_VERSION ?= 1.154.0
KUBESEC_VERSION ?= 2.14.2

help: ## Show this help message
	@echo 'Usage: make [target]'
	@echo ''
	@echo 'Available targets:'
	@awk 'BEGIN {FS = ":.*?## "} /^[a-zA-Z0-9_-]+:.*?## / {printf "  %-20s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

install: ## Install dependencies
	@echo "Ensure Rust toolchain is installed (rustup)."
	@rustup --version || echo "Install Rust from https://rustup.rs"

crds: ## Generate CRD YAML files from Rust types
	@echo "Generating CRD YAML files from crates/bindy-api/src/crd.rs..."
	@cargo run -p bindy-api --features crdgen --bin crdgen
	@echo "✓ CRD YAML files generated in deploy/operator/crds/"

crds-combined: crds ## Generate combined crds.yaml file for releases
	@echo "Creating combined crds.yaml file..."
	@echo "# Copyright (c) 2025 Erick Bourgeois, firestoned" > deploy/crds.yaml
	@echo "# SPDX-License-Identifier: Apache-2.0" >> deploy/crds.yaml
	@echo "#" >> deploy/crds.yaml
	@echo "# Combined CRD definitions for Bindy" >> deploy/crds.yaml
	@echo "# Install with: kubectl apply --server-side -f https://github.com/firestoned/bindy/releases/latest/download/crds.yaml" >> deploy/crds.yaml
	@echo "#" >> deploy/crds.yaml
	@echo "# --server-side is REQUIRED: the cluster CRDs exceed the 256KB" >> deploy/crds.yaml
	@echo "# kubectl.kubernetes.io/last-applied-configuration annotation limit that" >> deploy/crds.yaml
	@echo "# client-side apply relies on, and a plain 'kubectl apply' fails outright." >> deploy/crds.yaml
	@echo "#" >> deploy/crds.yaml
	@echo "# DO NOT EDIT MANUALLY - Generated from individual CRD files in deploy/operator/crds/" >> deploy/crds.yaml
	@echo "---" >> deploy/crds.yaml
	@for file in deploy/operator/crds/*.crd.yaml; do \
		echo "Processing $$file..."; \
		tail -n +4 "$$file" >> deploy/crds.yaml; \
		echo "---" >> deploy/crds.yaml; \
	done
	@echo "✓ Combined CRD file generated: deploy/crds.yaml"

# NOTE: the image substitutions below match `bindy[:@]...`, i.e. both a tag
# (`bindy:latest`) and a digest (`bindy@sha256:...`). The source deployment
# manifests currently carry a tag, but if they are ever digest-pinned (audit
# finding P2-8) a tag-only pattern would silently fail to match and the release
# would ship whatever digest was hardcoded, forever. Digest pinning itself cannot
# happen here: a digest only exists after the image is built and pushed, so the
# actual pin belongs in the release pipeline, after the push step.
install-yaml: crds-combined ## Generate single-file install.yaml (CRDs + RBAC + Deployment) for a given VERSION
	$(if $(VERSION),,$(error VERSION is required, e.g. make install-yaml VERSION=v0.1.0))
	@echo "Creating install.yaml for version $(VERSION)..."
	@{ \
		echo "# Copyright (c) 2025 Erick Bourgeois, firestoned"; \
		echo "# SPDX-License-Identifier: Apache-2.0"; \
		echo "#"; \
		echo "# Bindy $(VERSION) - single-file install"; \
		echo "# Install with: kubectl apply -f https://github.com/firestoned/bindy/releases/download/$(VERSION)/install.yaml"; \
		echo "#"; \
		echo "# DO NOT EDIT MANUALLY - Generated by 'make install-yaml VERSION=$(VERSION)'"; \
		echo ""; \
		echo "---"; \
		echo "# ============================================================"; \
		echo "# CRDs"; \
		echo "# ============================================================"; \
		for file in deploy/operator/crds/*.crd.yaml; do \
			tail -n +4 "$$file"; \
			echo "---"; \
		done; \
		echo ""; \
		cat deploy/operator/namespace.yaml; \
		echo "# ============================================================"; \
		echo "# RBAC"; \
		echo "# ============================================================"; \
		cat deploy/operator/rbac/serviceaccount.yaml; \
		cat deploy/operator/rbac/role.yaml; \
		cat deploy/operator/rbac/rolebinding.yaml; \
		cat deploy/operator/rbac/secrets-role.yaml; \
		cat deploy/operator/rbac/secrets-rolebinding.yaml; \
		echo ""; \
		echo "# ============================================================"; \
		echo "# Deployment"; \
		echo "# ============================================================"; \
		sed "s|image: ghcr.io/firestoned/bindy[:@].*|image: ghcr.io/firestoned/bindy:$(VERSION)|" deploy/operator/deployment.yaml; \
	} > deploy/install.yaml
	@echo "✓ install.yaml generated: deploy/install.yaml"

scout-yaml: ## Generate single-file scout.yaml (RBAC + Deployment) for a given VERSION
	$(if $(VERSION),,$(error VERSION is required, e.g. make scout-yaml VERSION=v0.1.0))
	@echo "Creating scout.yaml for version $(VERSION)..."
	@{ \
		echo "# Copyright (c) 2025 Erick Bourgeois, firestoned"; \
		echo "# SPDX-License-Identifier: Apache-2.0"; \
		echo "#"; \
		echo "# Bindy Scout $(VERSION) - single-file install"; \
		echo "# Install with: kubectl apply -f https://github.com/firestoned/bindy/releases/download/$(VERSION)/scout.yaml"; \
		echo "#"; \
		echo "# DO NOT EDIT MANUALLY - Generated by 'make scout-yaml VERSION=$(VERSION)'"; \
		echo ""; \
		echo "# ============================================================"; \
		echo "# RBAC"; \
		echo "# ============================================================"; \
		cat deploy/scout/serviceaccount.yaml; \
		echo "---"; \
		cat deploy/scout/clusterrole.yaml; \
		echo "---"; \
		cat deploy/scout/clusterrolebinding.yaml; \
		echo "---"; \
		cat deploy/scout/role.yaml; \
		echo "---"; \
		cat deploy/scout/rolebinding.yaml; \
		echo ""; \
		echo "# ============================================================"; \
		echo "# Deployment"; \
		echo "# ============================================================"; \
		sed "s|image: ghcr.io/firestoned/bindy[:@].*|image: ghcr.io/firestoned/bindy:$(VERSION)|" deploy/scout/deployment.yaml; \
	} > deploy/scout.yaml
	@echo "✓ scout.yaml generated: deploy/scout.yaml"

admission-policies-yaml: ## Generate combined admission-policies.yaml (all ValidatingAdmissionPolicies + bindings) for releases
	@echo "Creating combined admission-policies.yaml file..."
	@{ \
		echo "# Copyright (c) 2025 Erick Bourgeois, firestoned"; \
		echo "# SPDX-License-Identifier: Apache-2.0"; \
		echo "#"; \
		echo "# Combined ValidatingAdmissionPolicies for Bindy (defense-in-depth at the kube API server)"; \
		echo "# Install with: kubectl apply -f https://github.com/firestoned/bindy/releases/latest/download/admission-policies.yaml"; \
		echo "#"; \
		echo "# Requires Kubernetes 1.30+ (ValidatingAdmissionPolicy GA)."; \
		echo "#"; \
		echo "# NOTE: This bundle INCLUDES the opt-in RNDC-strict policy (05/06), which"; \
		echo "# rejects hmac-sha1 RNDC keys. Applying this file enforces that rejection and"; \
		echo "# may deny existing Bind9 instances that still use hmac-sha1."; \
		echo "#"; \
		echo "# DO NOT EDIT MANUALLY - Generated from individual files in deploy/admission-policies/"; \
		echo ""; \
		for file in deploy/admission-policies/[0-9][0-9]-*.yaml; do \
			echo "---"; \
			tail -n +3 "$$file"; \
		done; \
	} > deploy/admission-policies.yaml
	@echo "✓ Combined admission policies file generated: deploy/admission-policies.yaml"

pin-release-images: ## Rewrite the generated release manifests to pin the operator image by digest (P2-8)
	$(if $(VERSION),,$(error VERSION is required, e.g. make pin-release-images VERSION=v0.1.0))
	@echo "Resolving multi-arch digest for $(REGISTRY)/$(IMAGE_REPOSITORY):$(VERSION)..."
	@digest=$$(docker buildx imagetools inspect "$(REGISTRY)/$(IMAGE_REPOSITORY):$(VERSION)" --raw 2>/dev/null | sha256sum | awk '{print "sha256:"$$1}'); 	empty="sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"; 	if [ -z "$$digest" ] || [ "$$digest" = "$$empty" ]; then 	  echo "ERROR: could not resolve a digest for $(REGISTRY)/$(IMAGE_REPOSITORY):$(VERSION)."; 	  echo "       The image must be BUILT AND PUSHED before manifests can be digest-pinned."; 	  exit 1; 	fi; 	echo "  digest: $$digest"; 	for f in deploy/install.yaml deploy/scout.yaml; do 	  [ -f "$$f" ] || { echo "ERROR: $$f not generated; run 'make release-manifests' first"; exit 1; }; 	  sed -i.bak -E "s|image: $(REGISTRY)/$(IMAGE_REPOSITORY)[:@][^\"[:space:]]*|image: $(REGISTRY)/$(IMAGE_REPOSITORY)@$$digest|g" "$$f"; 	  rm -f "$$f.bak"; 	  if grep -q "image: $(REGISTRY)/$(IMAGE_REPOSITORY):" "$$f"; then 	    echo "ERROR: $$f still contains a tag reference after pinning"; exit 1; 	  fi; 	  echo "  ✓ pinned $$f"; 	done
	@echo "✓ Release manifests pinned by digest."

release-manifests: install-yaml scout-yaml admission-policies-yaml ## Generate all release manifests (install.yaml + scout.yaml + admission-policies.yaml) for a given VERSION
	@echo "✓ All release manifests generated for version $(VERSION)"

test: ## Run unit tests
	cargo test --all

test-integration: ## Run integration tests (requires Kubernetes)
	cargo test --test simple_integration -- --ignored

test-integ-multi-tenancy: ## Run multi-tenancy integration tests (requires Kubernetes)
	@echo "Running multi-tenancy integration tests..."
	@./tests/run_multi_tenancy_tests.sh

test-integ-cluster-provider: ## Run cluster provider resilience tests (requires Kubernetes)
	@echo "Running cluster provider resilience integration tests..."
	@chmod +x tests/cluster_provider_resilience_test.sh
	@./tests/cluster_provider_resilience_test.sh

# -----------------------------------------------------------------------------
# ValidatingAdmissionPolicy (CEL): defense-in-depth at the kube API server
# -----------------------------------------------------------------------------

admission-policies-install: ## Install bindy ValidatingAdmissionPolicies (k8s 1.30+)
	@echo "Installing bindy ValidatingAdmissionPolicies..."
	@kubectl apply -f deploy/admission-policies/01-bindy-acl-policy.yaml
	@kubectl apply -f deploy/admission-policies/02-bindy-acl-binding.yaml
	@kubectl apply -f deploy/admission-policies/03-bindy-zone-name-policy.yaml
	@kubectl apply -f deploy/admission-policies/04-bindy-zone-name-binding.yaml
	@kubectl apply -f deploy/admission-policies/07-bindy-pod-shape-policy.yaml
	@kubectl apply -f deploy/admission-policies/08-bindy-pod-shape-binding.yaml
	@kubectl apply -f deploy/admission-policies/09-bindy-dnssec-policy-policy.yaml
	@kubectl apply -f deploy/admission-policies/10-bindy-dnssec-policy-binding.yaml
	@kubectl apply -f deploy/admission-policies/11-bindy-operator-workload-sa-policy.yaml
	@kubectl apply -f deploy/admission-policies/12-bindy-operator-workload-sa-binding.yaml
	@kubectl apply -f deploy/admission-policies/13-bindy-record-value-policy.yaml
	@kubectl apply -f deploy/admission-policies/14-bindy-record-value-binding.yaml
	@kubectl apply -f deploy/admission-policies/15-bindy-image-provenance-policy.yaml
	@kubectl apply -f deploy/admission-policies/16-bindy-image-provenance-binding.yaml
	@kubectl apply -f deploy/admission-policies/17-bindy-configmap-integrity-policy.yaml
	@kubectl apply -f deploy/admission-policies/18-bindy-configmap-integrity-binding.yaml
	@kubectl apply -f deploy/admission-policies/21-bindy-scout-source-binding-policy.yaml
	@kubectl apply -f deploy/admission-policies/22-bindy-scout-source-binding-binding.yaml
	@echo "✓ Admission policies installed (07/08 pod-shape, 11/12 operator-workload-SA,"
	@echo "  17/18 ConfigMap integrity, 21/22 Scout source binding,"
	@echo "  15/16 image-provenance included; 11/12 is the compensating control for the"
	@echo "  cluster-wide operator Deployment grant, so it must not be skipped)."
	@echo "  Opt-in (breaking for clusters with existing hmac-sha1 RNDC keys):"
	@echo "    kubectl apply -f deploy/admission-policies/05-bindy-rndc-strict-policy.yaml"
	@echo "    kubectl apply -f deploy/admission-policies/06-bindy-rndc-strict-binding.yaml"

admission-policies-uninstall: ## Remove bindy ValidatingAdmissionPolicies
	@kubectl delete --ignore-not-found -f deploy/admission-policies/

# Exercises every fixture under deploy/admission-policies/tests/ via
# kubectl --dry-run=server. Fixtures named accept-* must succeed; fixtures
# named reject-* must be denied by the policy their header names
# ("Should be REJECTED by <policy-name>"): a rejection by anything else, such
# as the CRD schema, does not prove the policy matches. A fixture the schema
# refuses before any policy runs names `crd-schema`. Requires the policies to
# be installed first.
admission-policies-test: ## Validate VAPs against accept/reject fixtures
	@echo "Testing ValidatingAdmissionPolicies against fixtures..."
	@kubectl apply -f deploy/admission-policies/tests/setup/ >/dev/null
	@fail=0; \
	for f in deploy/admission-policies/tests/accept-*.yaml; do \
	  as_flag=$$(grep -oE -- '--as=[^ ]+' "$$f" 2>/dev/null | head -1); \
	  echo "  [ACCEPT] $$f $$as_flag"; \
	  if ! kubectl apply --dry-run=server $$as_flag -f "$$f" >/dev/null 2>&1; then \
	    echo "    ✗ FAIL: expected accept, got reject"; \
	    kubectl apply --dry-run=server $$as_flag -f "$$f" 2>&1 | sed 's/^/      /'; \
	    fail=1; \
	  else \
	    echo "    ✓ accepted"; \
	  fi; \
	done; \
	for f in deploy/admission-policies/tests/reject-*.yaml; do \
	  as_flag=$$(grep -oE -- '--as=[^ ]+' "$$f" 2>/dev/null | head -1); \
	  policy=$$(sed -nE 's/^# Should be REJECTED by `?([a-z0-9-]+).*/\1/p' "$$f" | head -1); \
	  echo "  [REJECT] $$f $$as_flag (by $${policy:-?})"; \
	  if [ -z "$$policy" ]; then \
	    echo "    ✗ FAIL: header must name the policy (# Should be REJECTED by <policy-name>)"; \
	    fail=1; continue; \
	  fi; \
	  if out=$$(kubectl apply --dry-run=server $$as_flag -f "$$f" 2>&1); then \
	    echo "    ✗ FAIL: expected reject, got accept"; \
	    fail=1; \
	  elif [ "$$policy" = crd-schema ] && echo "$$out" | grep -q " is invalid: "; then \
	    echo "    ✓ rejected by the CRD schema"; \
	  elif echo "$$out" | grep -q "'$$policy'"; then \
	    echo "    ✓ rejected by $$policy"; \
	  else \
	    echo "    ✗ FAIL: rejected, but not by $$policy:"; \
	    echo "$$out" | sed 's/^/      /'; \
	    fail=1; \
	  fi; \
	done; \
	if [ $$fail -ne 0 ]; then echo "✗ Admission policy tests FAILED."; exit 1; fi; \
	echo "✓ All admission policy fixtures behaved as expected."

test-all: test test-integration ## Run all tests (unit + integration)

test-lib: ## Run library tests only
	cargo test --lib

test-cov: ## Run tests with coverage using tarpaulin
	@command -v cargo-tarpaulin >/dev/null 2>&1 || { echo "Installing cargo-tarpaulin..."; cargo install --locked cargo-tarpaulin; }
	cargo tarpaulin --out Html --output-dir coverage --exclude-files tests.rs --timeout 300

test-cov-view: test-cov ## Run coverage and open report
	@echo "Coverage report generated in coverage/tarpaulin-report.html"
	open coverage/tarpaulin-report.html 2>/dev/null || echo "Open coverage/tarpaulin-report.html manually"

test-cov-ci: ## Run coverage for CI (text output)
	@command -v cargo-tarpaulin >/dev/null 2>&1 || { echo "Installing cargo-tarpaulin..."; cargo install --locked cargo-tarpaulin; }
	cargo tarpaulin --out Stdout --exclude-files tests.rs --timeout 300

# Security scanning targets
cargo-deny: ## Check dependencies for security, licenses, and supply chain issues
	@command -v cargo-deny >/dev/null 2>&1 || { echo "Installing cargo-deny..."; cargo install --locked cargo-deny; }
	@echo "Running cargo-deny checks..."
	@version=$$(cargo deny --version); \
	case "$$version" in \
		*" 0.19."*) cargo deny check --config .cargo/deny.toml ;; \
		*) cargo deny --config .cargo/deny.toml check ;; \
	esac

cargo-machete: ## Check for unused dependencies
	@command -v cargo-machete >/dev/null 2>&1 || { echo "Installing cargo-machete..."; cargo install --locked cargo-machete@0.9.2; }
	@echo "Running cargo-machete..."
	@cargo machete

cargo-deny-json: ## Run cargo-deny with JSON output (for CI automation)
	@command -v cargo-deny >/dev/null 2>&1 || { echo "Installing cargo-deny..."; cargo install --locked cargo-deny; }
	@echo "Running cargo-deny checks (JSON output)..."
	@version=$$(cargo deny --version); \
	case "$$version" in \
		*" 0.19."*) cargo deny --format json check --config .cargo/deny.toml ;; \
		*) cargo deny --format json --config .cargo/deny.toml check ;; \
	esac

gitleaks-install: ## Install gitleaks from GitHub with checksum verification
	@if ! command -v gitleaks >/dev/null 2>&1; then \
		echo "Installing gitleaks v$(GITLEAKS_VERSION)..."; \
		OS=$$(uname -s | tr '[:upper:]' '[:lower:]'); \
		ARCH=$$(uname -m); \
		case "$$ARCH" in \
			x86_64) ARCH="x64" ;; \
			aarch64|arm64) ARCH="arm64" ;; \
		esac; \
		PLATFORM="$${OS}_$${ARCH}"; \
		TARBALL="gitleaks_$(GITLEAKS_VERSION)_$${PLATFORM}.tar.gz"; \
		BASE_URL="https://github.com/gitleaks/gitleaks/releases/download/v$(GITLEAKS_VERSION)"; \
		echo "Downloading gitleaks for $${PLATFORM}..."; \
		curl -sSL -o /tmp/$${TARBALL} $${BASE_URL}/$${TARBALL}; \
		echo "Downloading checksums..."; \
		curl -sSL -o /tmp/gitleaks_checksums.txt $${BASE_URL}/gitleaks_$(GITLEAKS_VERSION)_checksums.txt; \
		echo "Verifying checksum..."; \
		cd /tmp && grep "$${TARBALL}" gitleaks_checksums.txt > checksum_file.txt; \
		if [ "$$OS" = "darwin" ]; then \
			shasum -a 256 -c checksum_file.txt || { echo "Checksum verification failed!"; rm -f $${TARBALL} gitleaks_checksums.txt checksum_file.txt; exit 1; }; \
		else \
			sha256sum -c checksum_file.txt || { echo "Checksum verification failed!"; rm -f $${TARBALL} gitleaks_checksums.txt checksum_file.txt; exit 1; }; \
		fi; \
		tar -xzf /tmp/$${TARBALL} -C /tmp; \
		if [ -w /usr/local/bin ]; then \
			mv /tmp/gitleaks /usr/local/bin/; \
		else \
			echo "Installing to ~/.local/bin (need sudo for /usr/local/bin)..."; \
			mkdir -p ~/.local/bin; \
			mv /tmp/gitleaks ~/.local/bin/; \
			export PATH="$$HOME/.local/bin:$$PATH"; \
		fi; \
		rm -f /tmp/$${TARBALL} /tmp/gitleaks_checksums.txt /tmp/checksum_file.txt; \
		echo "✓ Gitleaks v$(GITLEAKS_VERSION) installed successfully"; \
	else \
		echo "✓ Gitleaks already installed"; \
	fi

gitleaks: gitleaks-install ## Scan for hardcoded secrets and credentials
	@echo "Scanning for secrets with gitleaks..."
	@gitleaks detect --source . --verbose --redact

vexctl-install: ## Install vexctl OpenVEX CLI tool (requires Go)
	@if ! command -v vexctl >/dev/null 2>&1; then \
		echo "Installing vexctl v$(VEXCTL_VERSION)..."; \
		go install github.com/openvex/vexctl@v$(VEXCTL_VERSION) || { \
			echo "ERROR: go install failed. Ensure Go is installed: https://go.dev/doc/install"; \
			exit 1; \
		}; \
		echo "✓ vexctl v$(VEXCTL_VERSION) installed"; \
	else \
		echo "✓ vexctl already installed"; \
	fi

vex-validate: vexctl-install ## Validate VEX documents in vex/ with vexctl
	@echo "Validating VEX documents..."
	@for f in vex/*.openvex.json; do \
		echo "  Validating $$f..."; \
		vexctl merge "$$f" > /dev/null || exit 1; \
	done
	@echo "✓ All VEX documents are valid"

trivy-install: ## Install Trivy scanner from GitHub with checksum verification
	@if ! command -v trivy >/dev/null 2>&1; then \
		echo "Installing Trivy v$(TRIVY_VERSION)..."; \
		OS=$$(uname -s); \
		ARCH=$$(uname -m); \
		case "$$ARCH" in \
			x86_64) ARCH="64bit" ;; \
			aarch64|arm64) ARCH="ARM64" ;; \
		esac; \
		case "$$OS" in \
			Linux) PLATFORM="Linux-$${ARCH}" ;; \
			Darwin) PLATFORM="macOS-$${ARCH}" ;; \
			*) echo "Unsupported platform: $$OS"; exit 1 ;; \
		esac; \
		TARBALL="trivy_$(TRIVY_VERSION)_$${PLATFORM}.tar.gz"; \
		BASE_URL="https://github.com/aquasecurity/trivy/releases/download/v$(TRIVY_VERSION)"; \
		echo "Downloading Trivy for $${PLATFORM}..."; \
		curl -sSL -o /tmp/$${TARBALL} $${BASE_URL}/$${TARBALL}; \
		echo "Downloading checksums..."; \
		curl -sSL -o /tmp/trivy_checksums.txt $${BASE_URL}/trivy_$(TRIVY_VERSION)_checksums.txt; \
		echo "Verifying checksum..."; \
		EXPECTED_CHECKSUM=$$(grep "$${TARBALL}" /tmp/trivy_checksums.txt | awk '{print $$1}'); \
		if [ -z "$$EXPECTED_CHECKSUM" ]; then \
			echo "Error: Could not find checksum for $${TARBALL}"; \
			rm -f /tmp/$${TARBALL} /tmp/trivy_checksums.txt; \
			exit 1; \
		fi; \
		if [ "$$OS" = "Darwin" ]; then \
			ACTUAL_CHECKSUM=$$(shasum -a 256 /tmp/$${TARBALL} | awk '{print $$1}'); \
		else \
			ACTUAL_CHECKSUM=$$(sha256sum /tmp/$${TARBALL} | awk '{print $$1}'); \
		fi; \
		if [ "$$EXPECTED_CHECKSUM" != "$$ACTUAL_CHECKSUM" ]; then \
			echo "Checksum verification failed!"; \
			echo "Expected: $$EXPECTED_CHECKSUM"; \
			echo "Actual:   $$ACTUAL_CHECKSUM"; \
			rm -f /tmp/$${TARBALL} /tmp/trivy_checksums.txt; \
			exit 1; \
		fi; \
		echo "✓ Checksum verified"; \
		tar -xzf /tmp/$${TARBALL} -C /tmp; \
		if [ -w /usr/local/bin ]; then \
			mv /tmp/trivy /usr/local/bin/; \
		else \
			echo "Installing to ~/.local/bin (need sudo for /usr/local/bin)..."; \
			mkdir -p ~/.local/bin; \
			mv /tmp/trivy ~/.local/bin/; \
			export PATH="$$HOME/.local/bin:$$PATH"; \
		fi; \
		rm -f /tmp/$${TARBALL} /tmp/trivy_checksums.txt; \
		echo "✓ Trivy v$(TRIVY_VERSION) installed successfully"; \
	else \
		echo "✓ Trivy already installed: $$(trivy --version)"; \
	fi

trivy-image: trivy-install ## Scan container image for vulnerabilities (usage: make trivy-image IMAGE_TAG=latest)
	@if [ -z "$(IMAGE_TAG)" ]; then \
		echo "Error: IMAGE_TAG parameter required. Usage: make trivy-image IMAGE_TAG=latest"; \
		exit 1; \
	fi
	@echo "Scanning container image: $(REGISTRY)/$(IMAGE_REPOSITORY):$(IMAGE_TAG)"
	@trivy image \
		--severity HIGH,CRITICAL \
		--format table \
		--exit-code 0 \
		$(REGISTRY)/$(IMAGE_REPOSITORY):$(IMAGE_TAG)

trivy-image-sarif: trivy-install ## Scan container image and output SARIF (for GitHub Security)
	@if [ -z "$(IMAGE_TAG)" ]; then \
		echo "Error: IMAGE_TAG parameter required. Usage: make trivy-image-sarif IMAGE_TAG=latest"; \
		exit 1; \
	fi
	@echo "Scanning container image: $(REGISTRY)/$(IMAGE_REPOSITORY):$(IMAGE_TAG)"
	@trivy image \
		--severity HIGH,CRITICAL \
		--format sarif \
		--output trivy-image-results.sarif \
		$(REGISTRY)/$(IMAGE_REPOSITORY):$(IMAGE_TAG)
	@echo "✓ SARIF results written to trivy-image-results.sarif"

trivy-fs: trivy-install ## Scan filesystem for vulnerabilities and misconfigurations
	@echo "Scanning filesystem for vulnerabilities..."
	@trivy fs \
		--severity HIGH,CRITICAL \
		--scanners vuln,secret,misconfig \
		--format table \
		--exit-code 0 \
		.

trivy-fs-ci: trivy-install ## Scan filesystem for CVEs (exit-code 1 on HIGH/CRITICAL, for CI gates)
	@echo "Scanning filesystem for vulnerabilities (CI mode)..."
	@trivy fs \
		--severity HIGH,CRITICAL \
		--scanners vuln,secret,misconfig \
		--format table \
		--exit-code 1 \
		.

trivy-fs-sarif: trivy-install ## Scan filesystem and output SARIF (for GitHub Security)
	@echo "Scanning filesystem for vulnerabilities..."
	@trivy fs \
		--severity HIGH,CRITICAL \
		--scanners vuln,secret,misconfig \
		--format sarif \
		--output trivy-fs-results.sarif \
		.
	@echo "✓ SARIF results written to trivy-fs-results.sarif"

trivy-k8s: trivy-install ## Scan Kubernetes manifests for misconfigurations
	@echo "Scanning Kubernetes manifests in deploy/..."
	@trivy config \
		--severity HIGH,CRITICAL \
		--format table \
		--exit-code 0 \
		deploy/
	@echo ""
	@echo "Scanning Kubernetes manifests in examples/..."
	@trivy config \
		--severity HIGH,CRITICAL \
		--format table \
		--exit-code 0 \
		examples/

trivy-k8s-sarif: trivy-install ## Scan Kubernetes manifests and output SARIF (for GitHub Security)
	@echo "Scanning Kubernetes manifests in deploy/..."
	@trivy config \
		--severity HIGH,CRITICAL \
		--format sarif \
		--output trivy-k8s-deploy-results.sarif \
		deploy/
	@echo "✓ SARIF results written to trivy-k8s-deploy-results.sarif"
	@echo ""
	@echo "Scanning Kubernetes manifests in examples/..."
	@trivy config \
		--severity HIGH,CRITICAL \
		--format sarif \
		--output trivy-k8s-examples-results.sarif \
		examples/
	@echo "✓ SARIF results written to trivy-k8s-examples-results.sarif"

trivy-all: trivy-fs trivy-k8s ## Run all Trivy security scans (filesystem + Kubernetes manifests)
	@echo "✓ All Trivy scans completed"

semgrep-install: ## Install Semgrep via pipx (isolated Python app installer)
	@if ! command -v semgrep >/dev/null 2>&1; then \
		echo "Installing Semgrep v$(SEMGREP_VERSION) via pipx..."; \
		if ! command -v python3 >/dev/null 2>&1; then \
			echo "Error: Python 3 is required but not found. Please install Python 3.10 or later."; \
			exit 1; \
		fi; \
		if ! command -v pipx >/dev/null 2>&1; then \
			echo "Error: pipx is required but not found."; \
			echo "Install pipx with: python3 -m pip install --user pipx && python3 -m pipx ensurepath"; \
			echo "Or see: https://pipx.pypa.io/stable/installation/"; \
			exit 1; \
		fi; \
		pipx install "semgrep==$(SEMGREP_VERSION)"; \
		if ! command -v semgrep >/dev/null 2>&1; then \
			echo "⚠️  Semgrep installed but not found in PATH."; \
			echo "  Run: pipx ensurepath"; \
			echo "  Then restart your shell or run: source ~/.bashrc (or ~/.zshrc)"; \
			exit 1; \
		else \
			echo "✓ Semgrep v$(SEMGREP_VERSION) installed successfully"; \
		fi; \
	else \
		INSTALLED_VERSION=$$(semgrep --version | head -n1 | awk '{print $$1}'); \
		echo "✓ Semgrep already installed: $$INSTALLED_VERSION"; \
		if [ "$$INSTALLED_VERSION" != "$(SEMGREP_VERSION)" ]; then \
			echo "  (target version: $(SEMGREP_VERSION))"; \
		fi; \
	fi

semgrep: semgrep-install ## Run Semgrep SAST analysis with Rust, Kubernetes, and Docker rulesets
	@echo "Running Semgrep security analysis..."
	@semgrep scan \
		--config=p/rust \
		--config=p/kubernetes \
		--config=p/docker \
		--severity=ERROR \
		--severity=WARNING \
		--exclude='target/' \
		--exclude='*.lock' \
		--exclude='docs/' \
		--metrics=off \
		. || echo "⚠️  Semgrep found potential issues (see output above)"
	@echo "✓ Semgrep scan completed"

semgrep-sarif: semgrep-install ## Run Semgrep and output SARIF format (for GitHub Security)
	@echo "Running Semgrep security analysis (SARIF output)..."
	@semgrep scan \
		--config=p/rust \
		--config=p/kubernetes \
		--config=p/docker \
		--severity=ERROR \
		--severity=WARNING \
		--exclude='target/' \
		--exclude='*.lock' \
		--exclude='docs/' \
		--sarif \
		--output=semgrep-results.sarif \
		--metrics=off \
		. || true
	@echo "✓ SARIF results written to semgrep-results.sarif"

kubesec-install: ## Install Kubesec from GitHub with checksum verification
	@if ! command -v kubesec >/dev/null 2>&1; then \
		echo "Installing Kubesec v$(KUBESEC_VERSION)..."; \
		OS=$$(uname -s); \
		ARCH=$$(uname -m); \
		case "$$ARCH" in \
			x86_64) ARCH="amd64" ;; \
			aarch64|arm64) ARCH="arm64" ;; \
		esac; \
		case "$$OS" in \
			Linux) PLATFORM="linux_$${ARCH}" ;; \
			Darwin) PLATFORM="darwin_$${ARCH}" ;; \
			*) echo "Unsupported platform: $$OS"; exit 1 ;; \
		esac; \
		TARBALL="kubesec_$${PLATFORM}.tar.gz"; \
		BASE_URL="https://github.com/controlplaneio/kubesec/releases/download/v$(KUBESEC_VERSION)"; \
		echo "Downloading Kubesec for $${PLATFORM}..."; \
		curl -sSL -o /tmp/$${TARBALL} $${BASE_URL}/$${TARBALL}; \
		echo "Downloading checksums..."; \
		curl -sSL -o /tmp/kubesec_checksums.txt $${BASE_URL}/kubesec_checksums.txt; \
		echo "Verifying checksum..."; \
		EXPECTED_CHECKSUM=$$(grep "$${TARBALL}" /tmp/kubesec_checksums.txt | awk '{print $$1}'); \
		if [ -z "$$EXPECTED_CHECKSUM" ]; then \
			echo "Error: Could not find checksum for $${TARBALL}"; \
			rm -f /tmp/$${TARBALL} /tmp/kubesec_checksums.txt; \
			exit 1; \
		fi; \
		if [ "$$OS" = "Darwin" ]; then \
			ACTUAL_CHECKSUM=$$(shasum -a 256 /tmp/$${TARBALL} | awk '{print $$1}'); \
		else \
			ACTUAL_CHECKSUM=$$(sha256sum /tmp/$${TARBALL} | awk '{print $$1}'); \
		fi; \
		if [ "$$EXPECTED_CHECKSUM" != "$$ACTUAL_CHECKSUM" ]; then \
			echo "Checksum verification failed!"; \
			echo "Expected: $$EXPECTED_CHECKSUM"; \
			echo "Actual:   $$ACTUAL_CHECKSUM"; \
			rm -f /tmp/$${TARBALL} /tmp/kubesec_checksums.txt; \
			exit 1; \
		fi; \
		echo "✓ Checksum verified"; \
		tar -xzf /tmp/$${TARBALL} -C /tmp; \
		if [ -w /usr/local/bin ]; then \
			mv /tmp/kubesec /usr/local/bin/; \
		else \
			echo "Installing to ~/.local/bin (need sudo for /usr/local/bin)..."; \
			mkdir -p ~/.local/bin; \
			mv /tmp/kubesec ~/.local/bin/; \
			export PATH="$$HOME/.local/bin:$$PATH"; \
		fi; \
		rm -f /tmp/$${TARBALL} /tmp/kubesec_checksums.txt; \
		echo "✓ Kubesec v$(KUBESEC_VERSION) installed successfully"; \
	else \
		echo "✓ Kubesec already installed: $$(kubesec version 2>/dev/null || echo 'version unknown')"; \
	fi

kubesec: kubesec-install ## Scan Kubernetes manifests with Kubesec for security best practices
	@echo "Scanning Kubernetes manifests with Kubesec..."
	@TOTAL=0; CRITICAL=0; WARNING=0; \
	for file in deploy/operator/*.yaml deploy/operator/rbac/*.yaml examples/*.yaml; do \
		if [ -f "$$file" ]; then \
			echo "Scanning $$file..."; \
			RESULT=$$(kubesec scan "$$file" 2>&1); \
			SCORE=$$(echo "$$RESULT" | grep -o '"score":[0-9-]*' | head -1 | cut -d':' -f2 || echo ""); \
			if [ -n "$$SCORE" ]; then \
				if [ "$$SCORE" -lt 0 ]; then \
					echo "  ⚠️  Critical issues (Score: $$SCORE)"; \
					CRITICAL=$$((CRITICAL + 1)); \
				elif [ "$$SCORE" -lt 5 ]; then \
					echo "  ⚠️  Needs improvement (Score: $$SCORE)"; \
					WARNING=$$((WARNING + 1)); \
				else \
					echo "  ✓ Good (Score: $$SCORE)"; \
				fi; \
			else \
				echo "  ℹ️  CRD or multi-resource file (not scored)"; \
			fi; \
			TOTAL=$$((TOTAL + 1)); \
		fi; \
	done; \
	echo ""; \
	echo "Kubesec scan summary:"; \
	echo "  - Total files scanned: $$TOTAL"; \
	echo "  - Critical issues: $$CRITICAL"; \
	echo "  - Warnings: $$WARNING"; \
	echo "✓ Kubesec scan completed"

license-check: ## Check all dependency licenses against policy (fails on GPL/AGPL/SSPL)
	@command -v cargo-license >/dev/null 2>&1 || { echo "Installing cargo-license..."; cargo install --locked cargo-license; }
	@echo "Checking dependency licenses..."
	@VIOLATIONS=$$(cargo license --json 2>/dev/null | \
		jq -r '.[] | select(.license | test("(^| )GPL|AGPL|SSPL|EUPL|CDDL"; "i")) | "\(.name) \(.version): \(.license)"'); \
	if [ -n "$$VIOLATIONS" ]; then \
		echo "❌ Prohibited license(s) found:"; \
		echo "$$VIOLATIONS"; \
		exit 1; \
	else \
		echo "✓ All dependency licenses are compliant"; \
	fi

license-report: ## Generate full license report for all dependencies (outputs licenses.json)
	@command -v cargo-license >/dev/null 2>&1 || { echo "Installing cargo-license..."; cargo install --locked cargo-license; }
	@echo "Generating license report..."
	@cargo license --json > licenses.json
	@echo "✓ License report written to licenses.json"
	@echo ""
	@echo "License Summary:"
	@cargo license 2>/dev/null | sort | uniq -c | sort -rn | head -20

update-image-digests: ## Update all Docker base image digests to latest multi-arch manifest list digests
	@./scripts/pin-image-digests.sh

update-image-digests-dry-run: ## Show what update-image-digests would change without modifying files
	@./scripts/pin-image-digests.sh --dry-run

security-scan-local: cargo-deny gitleaks ## Run local security scans (pre-commit)
	@echo "✓ Local security scans completed"

security-scan-quick: cargo-deny gitleaks license-check ## Run quick security scans (for CI)
	@echo "✓ Quick security scans completed"

security-scan-full: cargo-deny gitleaks vex-validate trivy-all semgrep kubesec license-check ## Run all security scans (Phase 1-5 complete)
	@echo "✓ All security scans completed"

GHCR_OWNER ?= firestoned
GHCR_PACKAGE ?= bindy
ghcr-report: ## Read-only inventory of GHCR image versions (no deletion). Requires gh auth.
	@echo "GHCR package: $(GHCR_OWNER)/$(GHCR_PACKAGE), read-only inventory"
	@gh api "users/$(GHCR_OWNER)/packages/container/$(GHCR_PACKAGE)/versions" --paginate \
		| jq -rs 'add | { \
			total: length, \
			untagged: ([.[] | select((.metadata.container.tags // []) | length == 0)] | length), \
			pr: ([.[].metadata.container.tags[]? | select(startswith("pr-"))] | length), \
			sha: ([.[].metadata.container.tags[]? | select(startswith("sha-"))] | length), \
			dated_main: ([.[].metadata.container.tags[]? | select(test("^main-[0-9]"))] | length) \
		}'
	@echo "Nightly cleanup runs via .github/workflows/ghcr-cleanup.yaml (manifest-aware)."

install-git-hooks: ## Install git pre-commit hooks (gitleaks secret scanning)
	@echo "Installing git pre-commit hooks..."
	@if [ ! -d .git ]; then \
		echo "Error: Not a git repository"; \
		exit 1; \
	fi
	@ln -sf ../../scripts/pre-commit-gitleaks.sh .git/hooks/pre-commit
	@chmod +x .git/hooks/pre-commit
	@echo "✓ Git hooks installed successfully"
	@echo "  - Pre-commit hook: gitleaks secret scanning"
	@echo ""
	@echo "To bypass the hook (NOT RECOMMENDED): git commit --no-verify"

lint: ## Run linting and checks
	cargo fmt -- --check
	cargo clippy -- -D warnings

format: ## Format code
	cargo fmt

docker-build: ## Build Docker image
	./scripts/build-docker-fast.sh local

docker-build-kind: ## Build Docker image and load into both kind clusters, then restart deployments
	TAG=$(IMAGE_TAG) KIND_CLUSTER=$(KIND_CLUSTER) ./scripts/build-docker-fast.sh kind
	./scripts/kind-load-image.sh "$(REGISTRY)/$(IMAGE_NAME):$(IMAGE_TAG)" $(KIND_CLUSTER)
	./scripts/kind-load-image.sh "$(REGISTRY)/$(IMAGE_NAME):$(IMAGE_TAG)" $(KIND_SCOUT_CLUSTER)
	kubectl --context $(KIND_CONTEXT) rollout restart deployment -n $(NAMESPACE) 2>/dev/null || true
	kubectl --context $(KIND_SCOUT_CONTEXT) rollout restart deployment -n $(NAMESPACE) 2>/dev/null || true
	kubectl --context $(KIND_CONTEXT) rollout status deployment -n $(NAMESPACE) --timeout=60s 2>/dev/null || true
	kubectl --context $(KIND_SCOUT_CONTEXT) rollout status deployment -n $(NAMESPACE) --timeout=60s 2>/dev/null || true

docker-build-no-cache-kind: ## Build Docker image (no cache) and load into both kind clusters
	TAG=$(IMAGE_TAG) KIND_CLUSTER=$(KIND_CLUSTER) ./scripts/build-docker-fast.sh --no-cache kind
	./scripts/kind-load-image.sh "$(REGISTRY)/$(IMAGE_NAME):$(IMAGE_TAG)" $(KIND_CLUSTER)
	./scripts/kind-load-image.sh "$(REGISTRY)/$(IMAGE_NAME):$(IMAGE_TAG)" $(KIND_SCOUT_CLUSTER)
	kubectl --context $(KIND_CONTEXT) rollout restart deployment -n $(NAMESPACE) 2>/dev/null || true
	kubectl --context $(KIND_SCOUT_CONTEXT) rollout restart deployment -n $(NAMESPACE) 2>/dev/null || true
	kubectl --context $(KIND_CONTEXT) rollout status deployment -n $(NAMESPACE) --timeout=60s 2>/dev/null || true
	kubectl --context $(KIND_SCOUT_CONTEXT) rollout status deployment -n $(NAMESPACE) --timeout=60s 2>/dev/null || true

docker-push: ## Push Docker image
	docker push $(REGISTRY)/$(IMAGE_NAME):$(IMAGE_TAG)

deploy-crds: ## Deploy CRDs
	kubectl create -f deploy/operator/crds/

deploy-rbac: ## Deploy RBAC resources
	kubectl create namespace $(NAMESPACE) --dry-run=client -o yaml | kubectl apply -f -
	kubectl apply -f deploy/operator/rbac/ -n $(NAMESPACE)

deploy-operator: ## Deploy operator
	kubectl apply -f deploy/operator/ -n $(NAMESPACE)

deploy: deploy-crds deploy-rbac deploy-operator ## Deploy everything

undeploy: ## Remove operator
	kubectl delete -f deploy/operator/ -n $(NAMESPACE) || true
	kubectl delete -f deploy/operator/rbac/ -n $(NAMESPACE) || true
	kubectl delete -f deploy/operator/crds/ || true

clean: ## Clean build artifacts
	cargo clean
	rm -rf target/

run-local: ## Run operator locally
	RUST_LOG=info cargo run --release --bin bindy

# Kind cluster targets
kind-create: ## Create Kind cluster for testing (credentials in KIND_KUBECONFIG)
	kind create cluster --config deploy/kind-config.yaml --name $(KIND_CLUSTER)
	@echo "✓ kind credentials written to $(KIND_KUBECONFIG); use: export KUBECONFIG=$(KIND_KUBECONFIG)"

kind-kubeconfig: ## Print the export line for the kind clusters' dedicated kubeconfig
	@echo "export KUBECONFIG=$(KIND_KUBECONFIG)"

kind-deploy: ## Deploy to Kind cluster (creates cluster, builds, and deploys)
	./deploy/kind-deploy.sh

kind-test: ## Run tests on Kind cluster
	./deploy/kind-test.sh

kind-integration-test: ## Run full integration test suite (local build)
	./tests/integration_test.sh

REGRESSION_CLUSTER ?= bindy-regression

regression-test: ## Run kind-based regression suite (Phase A: admission policies; set REGRESSION_IMAGE=<ref> to add operator pod-shape + liveness phases)
	@chmod +x tests/regression_test.sh
	@CLUSTER_NAME=$(REGRESSION_CLUSTER) tests/regression_test.sh $(if $(REGRESSION_IMAGE),--image "$(REGRESSION_IMAGE)")

regression-test-fresh: ## Run the regression suite on a freshly recreated kind cluster
	@chmod +x tests/regression_test.sh
	@CLUSTER_NAME=$(REGRESSION_CLUSTER) tests/regression_test.sh --fresh $(if $(REGRESSION_IMAGE),--image "$(REGRESSION_IMAGE)")

ZONESPREAD_CLUSTER ?= bindy-zonespread

zone-spread-test: ## Run the zone-spreading e2e on a fresh three-zone kind cluster (topology spread across failure domains)
	@chmod +x tests/zone_spread_test.sh
	@CLUSTER_NAME=$(ZONESPREAD_CLUSTER) tests/zone_spread_test.sh $(if $(ZONESPREAD_IMAGE),--image "$(ZONESPREAD_IMAGE)")

TLS_TRANSPORT_CLUSTER ?= bindy-tls

tls-transport-test: ## Run the bindcar TLS e2e (cert-manager issues the sidecar cert; proves audit finding P2-4)
	@chmod +x tests/tls_transport_test.sh
	@CLUSTER_NAME=$(TLS_TRANSPORT_CLUSTER) tests/tls_transport_test.sh $(if $(TLS_TRANSPORT_IMAGE),--image "$(TLS_TRANSPORT_IMAGE)")

# ─────────────────────────────────────────────────────────────────────────────
# E2E suites
#
# The old monolithic e2e was one target that ran everything for ~40 minutes and
# told you "it failed" once, at the end. It is now one target per suite: each
# owns its own kind cluster, can be run on its own locally, and maps 1:1 to a
# job in .github/workflows/e2e.yaml so the suites run in parallel and report
# independently.
#
#   make e2e-lifecycle      zones/records come up and BIND9 actually serves them
#   make e2e-idempotency    re-applying the identical spec changes nothing
#   make e2e-restart        zones/records survive operator + operand restarts
#   make e2e-rust           tests/simple_integration.rs against a live API server
#   make e2e-multi-tenancy  namespace isolation
#   make e2e-scout          Scout's zone-scoped stale-cluster ARecord cleanup
#   make e2e-regression     admission policies + operand pod shape + liveness
#   make e2e-zone-spread    spec.placement topology spread on a 3-zone cluster
#   make e2e-tls            cert-manager-issued sidecar cert (audit P2-4)
#   make e2e-chaos          quick chaos: delete each primary, the secondary, then all BIND9 pods; all recover
#   make e2e-chaos-full     full chaos: 15 steps x 2 passes on a 3-node cluster (hours; not in CI)
#   make e2e-all            all of the above, sequentially
#
# Options:
#   E2E_IMAGE=<ref>   run against a prebuilt image instead of building locally
#   KEEP_CLUSTER=1    leave the kind cluster up after the suite (for debugging)
# ─────────────────────────────────────────────────────────────────────────────

E2E_IMAGE ?=
KEEP_CLUSTER ?=

E2E_LIFECYCLE_CLUSTER    ?= bindy-e2e-lifecycle
E2E_IDEMPOTENCY_CLUSTER  ?= bindy-e2e-idempotency
E2E_RESTART_CLUSTER      ?= bindy-e2e-restart
E2E_RUST_CLUSTER         ?= bindy-e2e-rust
E2E_MULTITENANCY_CLUSTER ?= bindy-e2e-multitenancy
E2E_SCOUT_CLUSTER        ?= bindy-e2e-scout
E2E_CHAOS_CLUSTER        ?= bindy-e2e-chaos
E2E_RNDC_SECRETREF_CLUSTER ?= bindy-e2e-rndc-secretref

# Shared image handoff for CI: one job builds and saves the tarball, every suite
# job loads it. Avoids paying for the same cross-compile once per suite.
E2E_IMAGE_TAG ?= ci-e2e
E2E_IMAGE_REF ?= ghcr.io/firestoned/bindy:$(E2E_IMAGE_TAG)
E2E_IMAGE_TAR ?= dist/bindy-e2e-image.tar

# $(1) = script path, $(2) = kind cluster name, $(3) = extra script arguments
define run-e2e-suite
	@chmod +x $(1)
	@CLUSTER_NAME=$(2) $(1) $(if $(E2E_IMAGE),--image "$(E2E_IMAGE)") $(3)
	@$(if $(KEEP_CLUSTER),echo "KEEP_CLUSTER set; leaving kind cluster '$(2)' up",kind delete cluster --name $(2) >/dev/null 2>&1 || true)
endef

e2e-image: ## Build the operator image once and save it to $(E2E_IMAGE_TAR) for the suite jobs to load
	@mkdir -p $(dir $(E2E_IMAGE_TAR))
	@TAG=$(E2E_IMAGE_TAG) ./scripts/build-docker-fast.sh local $(E2E_IMAGE_TAG)
	@docker save -o $(E2E_IMAGE_TAR) $(E2E_IMAGE_REF)
	@echo "✓ Saved $(E2E_IMAGE_REF) to $(E2E_IMAGE_TAR)"

e2e-image-load: ## Load the image saved by `make e2e-image` into the local Docker daemon
	@docker load -i $(E2E_IMAGE_TAR)
	@echo "✓ Loaded $(E2E_IMAGE_REF)"

e2e-lifecycle: ## E2E: zones/records come up and BIND9 actually serves them
	$(call run-e2e-suite,tests/e2e/lifecycle_test.sh,$(E2E_LIFECYCLE_CLUSTER))

e2e-idempotency: ## E2E: re-applying the identical spec creates no duplicates and loses nothing
	$(call run-e2e-suite,tests/e2e/idempotency_test.sh,$(E2E_IDEMPOTENCY_CLUSTER))

e2e-restart: ## E2E: zones/records survive an operator restart and an operand Pod wipe
	$(call run-e2e-suite,tests/e2e/restart_test.sh,$(E2E_RESTART_CLUSTER))

e2e-rust: ## E2E: tests/simple_integration.rs against a live API server
	$(call run-e2e-suite,tests/e2e/rust_api_test.sh,$(E2E_RUST_CLUSTER))

e2e-multi-tenancy: ## E2E: namespace isolation across Bind9Cluster/Bind9Instance/DNSZone
	$(call run-e2e-suite,tests/e2e/multi_tenancy_test.sh,$(E2E_MULTITENANCY_CLUSTER))

e2e-scout: ## E2E: Scout's zone-scoped stale-cluster ARecord cleanup (#474)
	$(call run-e2e-suite,tests/e2e/scout_test.sh,$(E2E_SCOUT_CLUSTER))

E2E_QUEEN_CLUSTER ?= bindy-e2e-queen
E2E_EDGE_CLUSTER  ?= bindy-e2e-edge

e2e-scout-multi: ## E2E: Scout one record per DNS name on two kind clusters (ADR-0026; needs E2E_IMAGE and BASE_IMAGE_REF)
	@chmod +x tests/e2e/scout_multi_cluster_test.sh
	@QUEEN_CLUSTER=$(E2E_QUEEN_CLUSTER) EDGE_CLUSTER=$(E2E_EDGE_CLUSTER) BASE_IMAGE_REF="$(BASE_IMAGE_REF)" \
		tests/e2e/scout_multi_cluster_test.sh --image "$(E2E_IMAGE)"
	@$(if $(KEEP_CLUSTER),echo "KEEP_CLUSTER set; leaving kind clusters up",kind delete cluster --name $(E2E_QUEEN_CLUSTER) >/dev/null 2>&1; kind delete cluster --name $(E2E_EDGE_CLUSTER) >/dev/null 2>&1 || true)

e2e-scout-gateway: ## E2E: Scout routes follow their Gateway's addresses on two kind clusters (ADR-0028; needs E2E_IMAGE)
	@chmod +x tests/e2e/scout_gateway_test.sh
	@QUEEN_CLUSTER=$(E2E_QUEEN_CLUSTER) EDGE_CLUSTER=$(E2E_EDGE_CLUSTER) \
		tests/e2e/scout_gateway_test.sh --image "$(E2E_IMAGE)"
	@$(if $(KEEP_CLUSTER),echo "KEEP_CLUSTER set; leaving kind clusters up",kind delete cluster --name $(E2E_QUEEN_CLUSTER) >/dev/null 2>&1; kind delete cluster --name $(E2E_EDGE_CLUSTER) >/dev/null 2>&1 || true)

E2E_EDGE_B_CLUSTER ?= bindy-e2e-edge-b

e2e-scout-guardrails: ## E2E: two edge clusters bound to their cluster names and zones at admission (ADR-0025; needs E2E_IMAGE)
	@chmod +x tests/e2e/scout_guardrails_test.sh
	@QUEEN_CLUSTER=$(E2E_QUEEN_CLUSTER) FOO_CLUSTER=$(E2E_EDGE_CLUSTER) BAR_CLUSTER=$(E2E_EDGE_B_CLUSTER) \
		tests/e2e/scout_guardrails_test.sh --image "$(E2E_IMAGE)"
	@$(if $(KEEP_CLUSTER),echo "KEEP_CLUSTER set; leaving kind clusters up",for c in $(E2E_QUEEN_CLUSTER) $(E2E_EDGE_CLUSTER) $(E2E_EDGE_B_CLUSTER); do kind delete cluster --name $$c >/dev/null 2>&1 || true; done)

e2e-rndc-secretref: ## E2E: an RNDC key from rndcKey.secretRef is mirrored, follows its source, and stays served (ADR-0023)
	$(call run-e2e-suite,tests/e2e/rndc_secretref_test.sh,$(E2E_RNDC_SECRETREF_CLUSTER))

e2e-regression: ## E2E: admission policies + operand pod shape + liveness
	$(call run-e2e-suite,tests/regression_test.sh,$(REGRESSION_CLUSTER),--fresh)

e2e-zone-spread: ## E2E: spec.placement topology spread on a three-zone cluster
	$(call run-e2e-suite,tests/zone_spread_test.sh,$(ZONESPREAD_CLUSTER))

e2e-tls: ## E2E: cert-manager-issued bindcar sidecar certificate (audit P2-4)
	$(call run-e2e-suite,tests/tls_transport_test.sh,$(TLS_TRANSPORT_CLUSTER))

e2e-chaos: ## E2E: quick chaos (delete each primary, the secondary, then all BIND9 pods; all must recover)
	$(call run-e2e-suite,tests/e2e/chaos_test.sh,$(E2E_CHAOS_CLUSTER))

e2e-chaos-full: ## E2E: full chaos, 15 steps x 2 passes on a 3-node cluster (hours; run by hand or on a schedule)
	@CHAOS_PROFILE=full $(MAKE) --no-print-directory e2e-chaos

E2E_SUITES = e2e-rust e2e-lifecycle e2e-idempotency e2e-restart e2e-multi-tenancy \
             e2e-scout e2e-rndc-secretref e2e-regression e2e-zone-spread e2e-tls e2e-chaos

e2e-all: ## Run every e2e suite sequentially (CI runs them in parallel instead)
	@for target in $(E2E_SUITES); do \
		echo ""; \
		echo "════════════════════════════════════════════════════════"; \
		echo "  make $$target"; \
		echo "════════════════════════════════════════════════════════"; \
		$(MAKE) $$target || exit 1; \
	done
	@echo ""
	@echo "✓ All e2e suites passed"

e2e-clean: ## Delete every kind cluster the e2e suites create
	@for c in $(E2E_LIFECYCLE_CLUSTER) $(E2E_IDEMPOTENCY_CLUSTER) $(E2E_RESTART_CLUSTER) \
	          $(E2E_RUST_CLUSTER) $(E2E_MULTITENANCY_CLUSTER) $(E2E_SCOUT_CLUSTER) $(E2E_CHAOS_CLUSTER) \
	          $(E2E_RNDC_SECRETREF_CLUSTER) $(E2E_QUEEN_CLUSTER) $(E2E_EDGE_CLUSTER) $(E2E_EDGE_B_CLUSTER) \
	          $(REGRESSION_CLUSTER) $(ZONESPREAD_CLUSTER) $(TLS_TRANSPORT_CLUSTER) \
	          $(CI_E2E_INTEGRATION_CLUSTER); do \
		kind delete cluster --name $$c >/dev/null 2>&1 || true; \
	done
	@echo "✓ E2E kind clusters deleted"

CI_E2E_IMAGE ?= ghcr.io/firestoned/bindy:ci-e2e
CI_E2E_INTEGRATION_CLUSTER ?= bindy-e2e

ci-e2e: ## Deprecated alias for `make e2e-all` (builds the image once, then runs every suite)
	@echo "==> Building operator image locally ($(CI_E2E_IMAGE))"
	@TAG=ci-e2e ./scripts/build-docker-fast.sh local ci-e2e
	@$(MAKE) e2e-all E2E_IMAGE=$(CI_E2E_IMAGE)
	@$(MAKE) e2e-clean


# ── CALM (Architecture as Code) ──────────────────────────────────────────────
# FINOS CALM models live in ./calm; the Mermaid diagrams under
# docs/src/architecture/calm-*.md are GENERATED from them. Node.js (>=20) is
# required; the CLI is fetched on demand via npx, pinned for reproducibility.
CALM_CLI_VERSION ?= 1.47.1
CALM ?= npx --yes @finos/calm-cli@$(CALM_CLI_VERSION)

calm-validate: ## Schema-validate every calm/*.architecture.json against CALM 1.2
	@command -v npx >/dev/null 2>&1 || { echo "Error: npx (Node.js >=20) not found."; exit 1; }
	@for f in calm/*.architecture.json; do \
		echo "==> validating $$f"; \
		$(CALM) validate -a "$$f" -f pretty || exit 1; \
	done
	@echo "✓ All CALM models valid."

calm-docs: ## Regenerate the Mermaid architecture pages from the CALM models
	@command -v npx >/dev/null 2>&1 || { echo "Error: npx (Node.js >=20) not found."; exit 1; }
	@CALM_CLI_VERSION=$(CALM_CLI_VERSION) ./scripts/calm-docs.sh

calm-docs-check: ## Verify the committed CALM Mermaid pages match the models (CI drift gate)
	@$(MAKE) calm-docs
	@git diff --exit-code -- docs/src/architecture/calm-*.md \
		|| { echo "ERROR: CALM docs are stale. Run 'make calm-docs' and commit the result."; exit 1; }
	@echo "✓ CALM docs are up to date."

kind-integration-test-ci: ## Run integration tests in CI mode (requires IMAGE_TAG env var)
	@echo "Running integration tests in CI mode..."
	@command -v kind >/dev/null 2>&1 || { echo "Error: kind not found. Install from https://kind.sigs.k8s.io/docs/user/quick-start/"; exit 1; }
	@command -v kubectl >/dev/null 2>&1 || { echo "Error: kubectl not found"; exit 1; }
	@echo "Checking for existing Kind cluster..."
	@kind delete cluster --name $(KIND_CLUSTER) 2>/dev/null || true
	@echo "Creating Kind cluster..."
	@kind create cluster --name $(KIND_CLUSTER) --config deploy/kind-config.yaml
	@kubectl cluster-info --context $(KIND_CONTEXT)
	@echo "Installing CRDs..."
	@kubectl --context $(KIND_CONTEXT) create namespace $(NAMESPACE) || true
	@kubectl --context $(KIND_CONTEXT) replace --force -f deploy/operator/crds/ 2>/dev/null || kubectl --context $(KIND_CONTEXT) create -f deploy/operator/crds/
	@echo "Installing RBAC..."
	@kubectl --context $(KIND_CONTEXT) apply -f deploy/operator/rbac/
	@echo "Deploying operator with image: $(REGISTRY)/$(IMAGE_REPOSITORY):$(IMAGE_TAG)"
	@sed -E "s|ghcr.io/firestoned/bindy[:@][^\"[:space:]]*|$(REGISTRY)/$(IMAGE_REPOSITORY):$(IMAGE_TAG)|g" deploy/operator/deployment.yaml | kubectl --context $(KIND_CONTEXT) apply -f -
	@kubectl --context $(KIND_CONTEXT) wait --for=condition=available --timeout=300s deployment/bindy -n $(NAMESPACE)
	@echo ""
	@echo "================================================"
	@echo "  Running Simple Integration Tests"
	@echo "================================================"
	@chmod +x tests/integration_test.sh
	@CLUSTER_NAME=$(KIND_CLUSTER) tests/integration_test.sh --image "$(REGISTRY)/$(IMAGE_REPOSITORY):$(IMAGE_TAG)" --skip-deploy || { echo "Simple integration tests failed"; $(MAKE) --no-print-directory kind-dump-diagnostics; kind delete cluster --name $(KIND_CLUSTER) || true; exit 1; }
	@echo ""
	@echo "================================================"
	@echo "  Running Multi-Tenancy Integration Tests"
	@echo "================================================"
	@chmod +x tests/run_multi_tenancy_tests.sh
	@CLUSTER_NAME=$(KIND_CLUSTER) tests/run_multi_tenancy_tests.sh || { echo "Multi-tenancy integration tests failed"; $(MAKE) --no-print-directory kind-dump-diagnostics; kind delete cluster --name $(KIND_CLUSTER) || true; exit 1; }
	@echo ""
	@echo "Cleaning up Kind cluster..."
	@kind delete cluster --name $(KIND_CLUSTER) || true
	@echo "✓ All integration tests completed successfully"

kind-dump-diagnostics: ## Print operator logs, bindy CRs, pods and events from the kind cluster (run before deleting it)
	@echo "════ kind diagnostics ($(KIND_CLUSTER)) ════"
	@kubectl --context $(KIND_CONTEXT) get pods -A -o wide 2>/dev/null || true
	@kubectl --context $(KIND_CONTEXT) -n $(NAMESPACE) get bind9clusters,bind9instances,dnszones -o wide 2>/dev/null || true
	@echo "── operator log (last 3000 lines) ──"
	@kubectl --context $(KIND_CONTEXT) -n $(NAMESPACE) logs deployment/bindy --tail=3000 --timestamps 2>/dev/null || true
	@echo "── events (most recent last) ──"
	@kubectl --context $(KIND_CONTEXT) get events -A --sort-by=.lastTimestamp 2>/dev/null | tail -80 || true

kind-cleanup: ## Delete Kind cluster
	./deploy/kind-cleanup.sh

kind-logs: ## Show operator logs from Kind cluster
	kubectl logs -n $(NAMESPACE) -l app=bindy -f --context kind-$(KIND_CLUSTER)

kind-create-scout: ## Create a second Kind cluster and install Scout (child cluster for multi-cluster testing)
	@echo "Creating Scout child cluster '$(KIND_SCOUT_CLUSTER)'..."
	@kind delete cluster --name $(KIND_SCOUT_CLUSTER) 2>/dev/null || true
	@kind create cluster --name $(KIND_SCOUT_CLUSTER) --config deploy/kind-scout-config.yaml
	@kubectl cluster-info --context $(KIND_SCOUT_CONTEXT)
	@echo "Loading image $(REGISTRY)/$(IMAGE_REPOSITORY):$(IMAGE_TAG) into Scout cluster..."
	@./scripts/kind-load-image.sh $(REGISTRY)/$(IMAGE_REPOSITORY):$(IMAGE_TAG) $(KIND_SCOUT_CLUSTER)
	@echo "Creating namespace $(NAMESPACE)..."
	@kubectl --context $(KIND_SCOUT_CONTEXT) create namespace $(NAMESPACE) || true
	@echo "Installing CRDs..."
	@kubectl --context $(KIND_SCOUT_CONTEXT) replace --force -f deploy/operator/crds/ 2>/dev/null || kubectl --context $(KIND_SCOUT_CONTEXT) create -f deploy/operator/crds/
	@echo "Installing Scout RBAC..."
	@kubectl --context $(KIND_SCOUT_CONTEXT) apply -f deploy/scout/serviceaccount.yaml
	@kubectl --context $(KIND_SCOUT_CONTEXT) apply -f deploy/scout/clusterrole.yaml
	@kubectl --context $(KIND_SCOUT_CONTEXT) apply -f deploy/scout/clusterrolebinding.yaml
	@kubectl --context $(KIND_SCOUT_CONTEXT) apply -f deploy/scout/role.yaml
	@kubectl --context $(KIND_SCOUT_CONTEXT) apply -f deploy/scout/rolebinding.yaml
	@echo "Deploying Scout with image: $(REGISTRY)/$(IMAGE_REPOSITORY):$(IMAGE_TAG)..."
	@sed -E "s|image: ghcr.io/firestoned/bindy[:@][^\"[:space:]]*|image: $(REGISTRY)/$(IMAGE_REPOSITORY):$(IMAGE_TAG)|g" deploy/scout/deployment.yaml \
		| kubectl --context $(KIND_SCOUT_CONTEXT) apply -f -
	@kubectl --context $(KIND_SCOUT_CONTEXT) wait --for=condition=available --timeout=120s deployment/bindy-scout -n $(NAMESPACE)
	@echo ""
	@echo "✓ Scout cluster '$(KIND_SCOUT_CLUSTER)' is ready"
	@echo "  kubectl --context $(KIND_SCOUT_CONTEXT) get pods -n $(NAMESPACE)"
	@echo ""
	@echo "  (kind credentials are in $(KIND_KUBECONFIG): export KUBECONFIG=$(KIND_KUBECONFIG))"
	@echo ""
	@echo "  To connect Scout to the Queen Bee cluster (multi-cluster mode):"
	@echo "    kubectl config use-context $(KIND_CONTEXT)"
	@echo "    bindy bootstrap mc -o scout-kubeconfig.yaml && kubectl --context $(KIND_SCOUT_CONTEXT) apply -f scout-kubeconfig.yaml && rm scout-kubeconfig.yaml"

kind-scout-cleanup: ## Delete the Scout child Kind cluster
	@echo "Deleting Scout cluster '$(KIND_SCOUT_CLUSTER)'..."
	@kind delete cluster --name $(KIND_SCOUT_CLUSTER) || true
	@echo "✓ Scout cluster deleted"

# Build targets
build: ## Build the Rust binary
	cargo build --release

build-debug: ## Build the Rust binary in debug mode
	cargo build

build-linux-debug: ## Build a Linux debug binary for the host architecture (arm64 → aarch64-unknown-linux-gnu, x86_64 → x86_64-unknown-linux-gnu)
	$(LINUX_LINKER_ENV) cargo build --target $(LINUX_TARGET)

# Documentation targets
docs: export PATH := $(HOME)/.local/bin:$(HOME)/.cargo/bin:$(PATH)
docs: ## Build all documentation (MkDocs + rustdoc + CRD API reference)
	@echo "Building all documentation..."
	@echo "Checking Poetry installation..."
	@command -v poetry >/dev/null 2>&1 || { echo "Error: Poetry not found. Install with: curl -sSL https://install.python-poetry.org | python3 -"; exit 1; }
	@echo "Ensuring documentation dependencies are installed..."
	@cd docs && poetry install --no-interaction --quiet
	@echo "Generating CRD API reference documentation..."
	@cargo run -p bindy-api --features crdgen --bin crddoc > docs/src/reference/api.md
	@echo "Building rustdoc API documentation..."
	@cargo doc --no-deps --all-features
	@echo "Building MkDocs documentation..."
	@cd docs && poetry run mkdocs build
	@echo "Copying rustdoc into documentation..."
	@mkdir -p docs/site/rustdoc
	@cp -r target/doc/* docs/site/rustdoc/
	@echo "Creating rustdoc index redirect..."
	@echo '<!DOCTYPE html>' > docs/site/rustdoc/index.html
	@echo '<html>' >> docs/site/rustdoc/index.html
	@echo '<head>' >> docs/site/rustdoc/index.html
	@echo '    <meta charset="utf-8">' >> docs/site/rustdoc/index.html
	@echo '    <title>Bindy API Documentation</title>' >> docs/site/rustdoc/index.html
	@echo '    <meta http-equiv="refresh" content="0; url=bindy/index.html">' >> docs/site/rustdoc/index.html
	@echo '</head>' >> docs/site/rustdoc/index.html
	@echo '<body>' >> docs/site/rustdoc/index.html
	@echo '    <p>Redirecting to <a href="bindy/index.html">Bindy API Documentation</a>...</p>' >> docs/site/rustdoc/index.html
	@echo '</body>' >> docs/site/rustdoc/index.html
	@echo '</html>' >> docs/site/rustdoc/index.html
	@echo "✓ Documentation built successfully in docs/site/"
	@echo "  - User guide: docs/site/index.html"
	@echo "  - API reference: docs/site/rustdoc/bindy/index.html"

docs-serve: export PATH := $(HOME)/.local/bin:$(PATH)
docs-serve: ## Serve documentation locally with live reload (MkDocs)
	@echo "Starting MkDocs development server with live reload..."
	@if lsof -ti :$(DOCS_PORT) >/dev/null 2>&1; then \
		echo "Killing existing process on port $(DOCS_PORT)..."; \
		lsof -ti :$(DOCS_PORT) | xargs kill -9; \
	fi
	@command -v poetry >/dev/null 2>&1 || { echo "Error: Poetry not found. Run ./scripts/setup-docs-env.sh first."; exit 1; }
	@echo "Ensuring documentation dependencies are installed..."
	@cd docs && poetry install --no-interaction --quiet
	@echo ""
	@echo "Documentation server starting at http://127.0.0.1:$(DOCS_PORT)"
	@echo "Live reload enabled - changes will auto-refresh your browser"
	@echo ""
	@echo "Watching:"
	@echo "  - Documentation content: docs/src/"
	@echo "  - Configuration: docs/mkdocs.yml"
	@echo "  - Theme files: docs/theme/"
	@echo ""
	@echo "Press Ctrl+C to stop"
	@echo ""
	@cd docs && poetry run mkdocs serve --watch-theme --livereload --dev-addr 127.0.0.1:$(DOCS_PORT)

docs-rustdoc: ## Build and open rustdoc API documentation only
	@echo "Building rustdoc API documentation..."
	@cargo doc --no-deps --all-features --open

docs-clean: ## Clean documentation build artifacts
	@echo "Cleaning documentation build artifacts..."
	@rm -rf docs/site/
	@rm -rf target/doc/
	@rm -rf docs/.venv/
	@rm -rf docs/poetry.lock
	@echo "✓ Documentation artifacts cleaned"

# Signing and verification targets
sign-verify-install: ## Install Cosign for signing and verification
	@echo "Checking for Cosign installation..."
	@if command -v cosign >/dev/null 2>&1; then \
		echo "✓ Cosign already installed: $$(cosign version)"; \
	else \
		echo "Installing Cosign..."; \
		if [ "$$(uname)" = "Darwin" ]; then \
			brew install cosign; \
		else \
			LATEST_VERSION=$$(curl -s https://api.github.com/repos/sigstore/cosign/releases/latest | grep tag_name | cut -d '"' -f 4); \
			curl -Lo /tmp/cosign "https://github.com/sigstore/cosign/releases/download/$${LATEST_VERSION}/cosign-linux-amd64"; \
			chmod +x /tmp/cosign; \
			sudo mv /tmp/cosign /usr/local/bin/; \
		fi; \
		echo "✓ Cosign installed successfully"; \
	fi

rebuild-release-images-validate: ## Refuse rebuild-release-images inputs outside v0.3.0..v0.5.x (TAGS, ALIASES)
	@TAGS="$(TAGS)" ALIASES='$(ALIASES)' ./scripts/validate-rebuild-inputs.sh

ci-gate: ## CI: decide "PR Checks Passed" from the gate job's needs (NEEDS_JSON, GITHUB_EVENT_NAME)
	@./scripts/ci-gate.sh

ci-gate-test: ## Unit tests for scripts/ci-gate.sh
	@./tests/ci_gate_test.sh

verify-image: ## Verify container image signature (usage: make verify-image IMAGE_TAG=v0.1.0)
	@echo "Verifying signature for image: $(REGISTRY)/$(IMAGE_REPOSITORY):$(IMAGE_TAG)"
	@command -v cosign >/dev/null 2>&1 || { echo "Error: cosign not found. Run 'make sign-verify-install' first."; exit 1; }
	@case "$(IMAGE_TAG)" in \
	  v0.[345]|v0.[345][.-]*) signer='$(SIGNER_IDENTITY_REGEXP)' ;; \
	  *) signer='$(SIGNER_RELEASE_IDENTITY_REGEXP)' ;; \
	esac; \
	cosign verify \
		--certificate-identity-regexp="$$signer" \
		--certificate-oidc-issuer='https://token.actions.githubusercontent.com' \
		$(REGISTRY)/$(IMAGE_REPOSITORY):$(IMAGE_TAG) | jq .
	@echo "✓ Image signature verified successfully"

verify-binary: ## Verify binary tarball signature (usage: make verify-binary TARBALL=bindy-linux-amd64.tar.gz)
	@if [ -z "$(TARBALL)" ]; then \
		echo "Error: TARBALL parameter required. Usage: make verify-binary TARBALL=bindy-linux-amd64.tar.gz"; \
		exit 1; \
	fi
	@if [ ! -f "$(TARBALL)" ]; then \
		echo "Error: Tarball not found: $(TARBALL)"; \
		exit 1; \
	fi
	@if [ ! -f "$(TARBALL).bundle" ]; then \
		echo "Error: Signature bundle not found: $(TARBALL).bundle"; \
		exit 1; \
	fi
	@echo "Verifying signature for: $(TARBALL)"
	@command -v cosign >/dev/null 2>&1 || { echo "Error: cosign not found. Run 'make sign-verify-install' first."; exit 1; }
	@cosign verify-blob \
		--bundle "$(TARBALL).bundle" \
		--certificate-identity-regexp='$(SIGNER_RELEASE_IDENTITY_REGEXP)' \
		--certificate-oidc-issuer='https://token.actions.githubusercontent.com' \
		"$(TARBALL)"
	@echo "✓ Binary signature verified successfully"

sign-binary: ## Sign a binary tarball locally (requires TARBALL parameter, e.g., make sign-binary TARBALL=bindy-linux-amd64.tar.gz)
	@if [ -z "$(TARBALL)" ]; then \
		echo "Error: TARBALL parameter required. Usage: make sign-binary TARBALL=bindy-linux-amd64.tar.gz"; \
		exit 1; \
	fi
	@if [ ! -f "$(TARBALL)" ]; then \
		echo "Error: Tarball not found: $(TARBALL)"; \
		exit 1; \
	fi
	@echo "Signing tarball: $(TARBALL)"
	@command -v cosign >/dev/null 2>&1 || { echo "Error: cosign not found. Run 'make sign-verify-install' first."; exit 1; }
	@COSIGN_EXPERIMENTAL=1 cosign sign-blob \
		--bundle "$(TARBALL).bundle" \
		"$(TARBALL)"
	@echo "✓ Tarball signed successfully"
	@echo "  - Signature bundle: $(TARBALL).bundle"

# ── SBOMs and SLSA provenance (ADR-0010) ──────────────────────────────────────
# CI generates binary SBOMs with firestoned/github-actions/rust/generate-sbom
# and image SBOMs with Syft; these targets post-process, gate and verify them
# the same way locally and in CI.
SBOM_DIR             ?= sbom
SBOM_SPEC_VERSION    ?= 1.5
SBOM_TARGET          ?= x86_64-unknown-linux-gnu
SOURCE_URI           := github.com/firestoned/bindy
SLSA_VERIFIER_VERSION ?= v2.7.1
CYCLONEDX_PREDICATE  := https://cyclonedx.org/bom
# Releases are signed by build.yaml at a tag (release.yaml before v0.6.0);
# historical images rebuilt for disaster recovery are signed by
# rebuild-release-images.yaml on main. Anchor all three so a fork or a
# similarly named repository cannot satisfy verification.
SIGNER_IDENTITY_REGEXP := ^https://github\.com/firestoned/bindy/\.github/workflows/((build|release)\.yaml@refs/tags/|rebuild-release-images\.yaml@refs/heads/main$$)
# The release identity alone. Binaries are never rebuilt, and an image tag
# outside the recovery scope (v0.3.0 to v0.5.x, scripts/validate-rebuild-inputs.sh)
# must carry a release signature: the rebuild identity cannot vouch for it.
SIGNER_RELEASE_IDENTITY_REGEXP := ^https://github\.com/firestoned/bindy/\.github/workflows/(build|release)\.yaml@refs/tags/

sbom-generate: ## Generate the bindy binary SBOM locally (usage: make sbom-generate SBOM_TARGET=x86_64-unknown-linux-gnu)
	@command -v cargo-cyclonedx >/dev/null 2>&1 || { echo "Error: cargo-cyclonedx not found. Run 'cargo install cargo-cyclonedx --locked --version 0.5.9'."; exit 1; }
	@cargo cyclonedx --manifest-path crates/bindy/Cargo.toml --all --describe crate \
		--target $(SBOM_TARGET) --spec-version $(SBOM_SPEC_VERSION) --format json
	@echo "✓ SBOM generated: crates/bindy/bindy.cdx.json"

sbom-stage: ## Stage, annotate and gate the binary SBOM (usage: make sbom-stage SBOM_NAME=bindy-linux-amd64)
	@if [ -z "$(SBOM_NAME)" ]; then echo "Error: SBOM_NAME required, e.g. SBOM_NAME=bindy-linux-amd64"; exit 1; fi
	@test -f crates/bindy/bindy.cdx.json || { echo "Error: crates/bindy/bindy.cdx.json not found; generate it first"; exit 1; }
	@mkdir -p $(SBOM_DIR)
	@cp crates/bindy/bindy.cdx.json $(SBOM_DIR)/$(SBOM_NAME).cdx.json
	@$(MAKE) --no-print-directory sbom-annotate SBOM=$(SBOM_DIR)/$(SBOM_NAME).cdx.json
	@$(MAKE) --no-print-directory sbom-check SBOM=$(SBOM_DIR)/$(SBOM_NAME).cdx.json

sbom-annotate: ## Add producer metadata (supplier, author) to an SBOM if absent (usage: make sbom-annotate SBOM=file.cdx.json)
	@if [ -z "$(SBOM)" ]; then echo "Error: SBOM required"; exit 1; fi
	@./scripts/sbom.sh annotate "$(SBOM)"

sbom-check: ## Fail unless an SBOM meets the NTIA minimum elements (usage: make sbom-check SBOM=file.cdx.json)
	@if [ -z "$(SBOM)" ]; then echo "Error: SBOM required"; exit 1; fi
	@./scripts/sbom.sh check "$(SBOM)"

# ── CBOM: cryptographic bill of materials (ADR-0011, roadmap 28) ─────────────
CBOM_FILE ?= $(SBOM_DIR)/bindy-cbom.cdx.json

cbom-generate: ## Stamp the curated CBOM template with build facts (serial, timestamp, versions from Cargo.lock)
	@./scripts/cbom.sh generate "$(CBOM_FILE)"

cbom-check: ## Fail unless the CBOM meets the ADR-0011 quality gate (usage: make cbom-check [CBOM_FILE=file.cdx.json])
	@./scripts/cbom.sh check "$(CBOM_FILE)"

cbom-stage: ## Generate and gate the release CBOM (mirrors sbom-stage)
	@$(MAKE) --no-print-directory cbom-generate
	@$(MAKE) --no-print-directory cbom-check

provenance-subjects: ## Write base64 SLSA subjects for every file in DIR (signature bundles excluded) to OUT (usage: make provenance-subjects DIR=subjects OUT=subjects.b64)
	@if [ -z "$(DIR)" ] || [ -z "$(OUT)" ]; then echo "Error: DIR and OUT required"; exit 1; fi
	@cd "$(DIR)" && find . -maxdepth 1 -type f ! -name '.*' ! -name '*.bundle' -print0 | sort -z \
		| xargs -0 sha256sum | sed 's| \./| |' > "$(CURDIR)/subjects.sha256"
	@cat "$(CURDIR)/subjects.sha256"
	@base64 -w0 < "$(CURDIR)/subjects.sha256" > "$(OUT)"
	@echo "✓ $$(wc -l < "$(CURDIR)/subjects.sha256" | tr -d ' ') provenance subjects written to $(OUT)"

image-digest-record: ## Record a pushed image and its digest as JSON (usage: make image-digest-record IMAGE=ghcr.io/firestoned/bindy DIGEST=sha256:... OUT=file.json)
	@if [ -z "$(IMAGE)" ] || [ -z "$(DIGEST)" ] || [ -z "$(OUT)" ]; then echo "Error: IMAGE, DIGEST and OUT required"; exit 1; fi
	@case "$(DIGEST)" in sha256:*) ;; *) echo "Error: DIGEST must be sha256:<hex>"; exit 1;; esac
	@jq -n --arg image "$(IMAGE)" --arg digest "$(DIGEST)" '{image: $$image, digest: $$digest}' > "$(OUT)"
	@cat "$(OUT)"

image-digests-matrix: ## Print the image digest records in DIR as one compact JSON array (usage: make -s image-digests-matrix DIR=digests)
	@if [ -z "$(DIR)" ]; then echo "Error: DIR required"; exit 1; fi
	@jq -s -c '.' "$(DIR)"/*.json

slsa-verifier-install: ## Install slsa-verifier (pinned by SLSA_VERIFIER_VERSION)
	@if command -v slsa-verifier >/dev/null 2>&1; then \
		echo "✓ slsa-verifier already installed: $$(slsa-verifier version 2>&1 | head -1)"; \
	else \
		go install github.com/slsa-framework/slsa-verifier/v2/cli/slsa-verifier@$(SLSA_VERIFIER_VERSION) \
			&& echo "✓ slsa-verifier $(SLSA_VERIFIER_VERSION) installed"; \
	fi

verify-provenance: ## Verify SLSA L3 provenance of a release file (usage: make verify-provenance ARTIFACT=bindy-linux-amd64.tar.gz VERSION=v0.8.0)
	@if [ -z "$(ARTIFACT)" ] || [ -z "$(VERSION)" ]; then echo "Error: ARTIFACT and VERSION required, e.g. ARTIFACT=bindy-linux-amd64.tar.gz VERSION=v0.8.0"; exit 1; fi
	@command -v slsa-verifier >/dev/null 2>&1 || { echo "Error: slsa-verifier not found. Run 'make slsa-verifier-install'."; exit 1; }
	@slsa-verifier verify-artifact "$(ARTIFACT)" \
		--provenance-path "$${PROVENANCE:-$(patsubst v%,%,$(VERSION)).intoto.jsonl}" \
		--source-uri $(SOURCE_URI) --source-tag $(VERSION)
	@echo "✓ $(ARTIFACT): SLSA provenance verified against $(SOURCE_URI)@$(VERSION)"

verify-image-provenance: ## Verify SLSA L3 provenance of an image (usage: make verify-image-provenance IMAGE=ghcr.io/firestoned/bindy@sha256:... VERSION=v0.8.0)
	@if [ -z "$(IMAGE)" ] || [ -z "$(VERSION)" ]; then echo "Error: IMAGE (by digest) and VERSION required"; exit 1; fi
	@case "$(IMAGE)" in *@sha256:*) ;; *) echo "Error: IMAGE must be pinned by digest (repo@sha256:...)"; exit 1;; esac
	@command -v slsa-verifier >/dev/null 2>&1 || { echo "Error: slsa-verifier not found. Run 'make slsa-verifier-install'."; exit 1; }
	@slsa-verifier verify-image "$(IMAGE)" --source-uri $(SOURCE_URI) --source-tag $(VERSION)
	@echo "✓ $(IMAGE): SLSA provenance verified against $(SOURCE_URI)@$(VERSION)"

verify-sbom-attestation: ## Verify the signed SBOM attestation of a release file or image (usage: make verify-sbom-attestation ARTIFACT=bindy-linux-amd64.tar.gz | ARTIFACT=oci://ghcr.io/firestoned/bindy@sha256:...)
	@if [ -z "$(ARTIFACT)" ]; then echo "Error: ARTIFACT required"; exit 1; fi
	@command -v gh >/dev/null 2>&1 || { echo "Error: gh (GitHub CLI) not found"; exit 1; }
	@gh attestation verify "$(ARTIFACT)" --repo firestoned/bindy \
		--predicate-type $(CYCLONEDX_PREDICATE) \
		--signer-workflow firestoned/bindy/.github/workflows/build.yaml
	@echo "✓ $(ARTIFACT): CycloneDX SBOM attestation verified"
