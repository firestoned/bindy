# 0033: aws-lc-rs as the crypto provider, for hybrid post-quantum TLS key exchange

- **Status:** Accepted
- **Date:** 2026-12-29
- **Deciders:** Erick Bourgeois
- **Supersedes:** the ring-only crypto-provider choice (the `reqwest` comment in the workspace `Cargo.toml`, and the `ring_provider()` stopgap of roadmap 28 Phase 2)
- **Amends:** [ADR-0004](0004-bindcar-tls-transport.md) (the bindcar TLS client's provider) and [ADR-0011](0011-cryptographic-bill-of-materials.md) (the CBOM's control-plane TLS entries)
- **Related:** [Roadmap 28 Phase 2](../../.github/community/28-pqc-readiness.md) (hybrid post-quantum key exchange on control-plane TLS); bindcar ADR-0003, "PQC-only TLS key exchange by default" ([bindcar #177](https://github.com/firestoned/bindcar/pull/177)); [ADR-0010](0010-release-sbom-and-slsa-build-l3.md) (SBOM)

## Context

bindy speaks TLS on two control-plane links: to the Kubernetes API (kube's
client, through hyper-rustls) and, when `bindcarConfig.tls` is set, to each
bindcar sidecar (reqwest with a CA-pinned rustls `ClientConfig`, ADR-0004).
Both ran on rustls with the *ring* provider, installed process-wide in
`main.rs`. ring was a deliberate choice: the `reqwest` comment in `Cargo.toml`
kept aws-lc-rs out of the graph so that no C/assembly crypto library
(aws-lc-sys) was compiled into the operator.

Three things changed that choice from a preference into a blocker:

1. **bindcar now refuses classical key exchange.** bindcar ADR-0003 (#177)
   makes its TLS listener accept only TLS 1.3 with a hybrid ML-KEM group
   (`X25519MLKEM768` or `secp256r1MLKEM768`). A client that offers only
   classical groups fails the handshake (rustls `PeerIncompatible:
   NoKxGroupsInCommon`). ring has no ML-KEM, so a TLS-enabled bindy cannot
   reach a bindcar with that default at all.
2. **The only workaround is weaker.** bindcar's opt-out,
   `BIND_TLS_KEY_EXCHANGE=pqc-preferred`, accepts classical clients again,
   which leaves every bindy-to-bindcar session (bearer tokens, zone data, TSIG
   material in transit) open to harvest-now-decrypt-later.
3. **rustls deprecated the ring provider constructor** in 0.23.48 ("no support
   for post-quantum algorithms"). bindy has carried one
   `#[allow(deprecated)]` in `bindy_controller_sdk::crypto::ring_provider()`
   since 2026-12-07, citing roadmap 28 Phase 2, waiting for this decision.

## Decision

1. **aws-lc-rs is bindy's only rustls crypto provider.**
   `bindy_controller_sdk::crypto::provider()` returns
   `rustls::crypto::aws_lc_rs::default_provider()`. `main.rs` installs it as
   the process default before any TLS use; the bindcar client's
   `ClientConfig` and its certificate verifier take it explicitly; the test
   harnesses install it too. The deprecated ring constructor and its
   `#[allow(deprecated)]` are gone.
2. **Hybrid is offered first, never forced.** rustls is built with
   `aws-lc-rs` and `prefer-post-quantum`, so the first key share is
   `X25519MLKEM768`. Classical `X25519`, `secp256r1` and `secp384r1` stay on
   offer. A PQC-only bindcar negotiates the hybrid group; a peer without
   ML-KEM (most Kubernetes API servers today) negotiates `X25519` and the
   connection works as before. TLS stays 1.3 only (rustls without `tls12`), as
   it already was.
3. **One crypto backend in the graph.** Every crate that chose ring now uses
   aws-lc-rs: kube with `default-features = false` plus `aws-lc-rs` (kube 5's
   defaults enable ring), hickory with `dnssec-aws-lc-rs` instead of
   `dnssec-ring`, rustls-webpki with `aws-lc-rs`. `reqwest` keeps
   `rustls-no-provider`, so it uses the installed provider and does not pull a
   second one.
4. **The provider is pinned by tests.** `crypto_tests.rs` asserts the first
   key exchange group is `X25519MLKEM768`, that `X25519` remains for fallback,
   and that the cipher suites are aws-lc-rs' table, so a provider change is a
   reviewed change. `tls_client_tests.rs` runs real in-memory handshakes with
   bindy's bindcar `ClientConfig`: against a PQC-only server (TLS 1.3,
   `X25519MLKEM768` and `SECP256R1MLKEM768` only) it negotiates
   `X25519MLKEM768`; against a classical-only server it falls back to
   `X25519`; a classical-only client is refused by the PQC-only server.

## Consequences

**Gained.**

- TLS-enabled bindy works against PQC-only bindcar (bindcar ADR-0003) without
  the `pqc-preferred` opt-out. Every bindy-to-bindcar session uses hybrid
  post-quantum key exchange, closing the harvest-now-decrypt-later exposure
  on the link that carries bearer tokens and zone data.
- The Kubernetes API link gets hybrid key exchange wherever the API server
  supports it, with no configuration, and classical fallback everywhere else.
- The rustls deprecation warning is resolved rather than suppressed.

**Paid.**

- **C/assembly in the build.** aws-lc-sys compiles AWS-LC (C and assembly)
  into the operator binary. This is the supply-chain cost the ring-only
  choice avoided: a larger, audited-but-foreign code base in the trust base,
  and a C toolchain in the build. ring already compiled C and assembly too,
  so the toolchain requirement is not new. aws-lc-sys uses its `cc`-based
  builder on bindy's targets (Linux x86_64 and aarch64 glibc, macOS, Windows
  MSVC all ship pre-generated bindings), so **cmake and clang are not
  required**; it falls back to cmake only for FIPS, no-asm or sanitizer
  builds, or targets without pre-generated bindings (bindcar needed cmake in
  its `Dockerfile.chef` for that reason). bindy's Dockerfiles copy
  pre-built binaries and compile no Rust, so they are unchanged.
- **Build time and binary size** grow by the AWS-LC compile and its code.
- **Licences.** aws-lc-rs and aws-lc-sys are `ISC AND (Apache-2.0 OR ISC)`
  plus permissive components (Apache-2.0, MIT, BSD-3-Clause), all within the
  existing cargo-deny policy. ring's `OpenSSL` allowance and licence
  clarification in `.cargo/deny.toml` are removed with ring.
- **SBOM noise.** `Cargo.lock` and the cargo-cyclonedx SBOM still list
  `ring 0.17`: hickory-proto and rustls-webpki reference it through weak
  `ring?/std` and `ring?/alloc` features, which `cargo metadata` resolves as
  if active. It is not compiled: `cargo tree -i ring` (all features, all
  targets) is empty, a JSON `cargo check` builds no `ring` artifact, and the
  `bindy` binary has no `ring_core_0_17` symbols. The curated CBOM
  (ADR-0011) lists aws-lc-rs and aws-lc-sys, not ring.

**Upgrade coupling.** With `bindcarConfig.tls` set, a bindcar with PQC-only
TLS needs this bindy release or later. Default installs are safe: bindy pins
its default bindcar image (`DEFAULT_BINDCAR_IMAGE`) and only moves it to a
PQC-only bindcar in a release that includes this ADR. An operator who
overrides `bindcarConfig.image` must upgrade bindy first. bindcar's opt-out,
`BIND_TLS_KEY_EXCHANGE=pqc-preferred`, is not reachable through bindy:
`BIND_TLS_*` is a reserved env prefix (reconciler guard, admission policy 19),
so tenants cannot weaken the sidecar's TLS. The migration guide says so.

**Not done here (roadmap 28 Phase 2, still open).** Exporting the negotiated
key exchange group as a metric, and asserting it in the TLS e2e suite
(`make tls-transport-test`), so "are we post-quantum on the wire" is
answerable from a running cluster, not only from unit tests.

## Alternatives considered

- **Stay on ring until it grows ML-KEM.** Not viable: it makes TLS to a
  PQC-only bindcar impossible and depends on an uncommitted ring roadmap.
- **The `rustls-post-quantum` crate layered over ring.** Its ML-KEM
  implementation comes from aws-lc-rs, so it brings aws-lc-sys into the graph
  anyway while keeping two providers. Strictly worse than one provider.
- **Set `BIND_TLS_KEY_EXCHANGE=pqc-preferred` on every sidecar.** Keeps ring
  but defeats the point of bindcar ADR-0003: sessions stay classical and
  harvest-now-decrypt-later exposed. bindy would also have to stop reserving
  `BIND_TLS_*`, reopening the hole that reservation closes.
- **aws-lc-rs in FIPS mode.** Requires cmake, Go and a FIPS-validated build of
  AWS-LC; no current requirement asks for FIPS 140-3. Revisit if one does.
