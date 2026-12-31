# 28: Post-Quantum Cryptography (PQC) Readiness

> **Goal.** Know every cryptographic algorithm bindy ships, configures or
> depends on; migrate the surfaces that can move today (symmetric hygiene,
> hybrid post-quantum TLS key exchange, and opt-in ML-DSA-44 DNSSEC signing
> now that BIND9 has it); and adopt each remaining post-quantum surface in
> the first upstream release that supports it, ahead of the NIST IR 8547
> timeline (quantum-vulnerable algorithms deprecated after 2030, disallowed
> after 2035).
>
> **Stop condition.** A cryptographic bill of materials (CBOM) is published
> with every release; control-plane TLS negotiates a hybrid post-quantum key
> exchange by default; no SHA-1-class algorithm is accepted by any CRD without
> a deprecation warning; a `DNSZone` can be signed with ML-DSA-44 (DNSSEC
> algorithm 18) on a BIND9 image that supports it, proven end to end on kind
> with DS extraction and a validating resolver; the threat model names a
> quantum-capable adversary with explicit harvest-now-decrypt-later (HNDL)
> analysis; and every surface still blocked upstream (sigstore signatures,
> a stable BIND9 release with ML-DSA, parent-zone acceptance of algorithm
> 18) has a tracked watch item with a revisit date.
>
> **Updated 2026-12-07.** This roadmap was written (2026-10-04) when no
> BIND9 release could sign with a post-quantum algorithm. That changed:
> BIND 9.21.28 (development branch) signs, validates and runs
> `dnssec-policy` with ML-DSA-44, DNSSEC algorithm 18 (ISC MR !12769,
> merged 2026-09-17). Phase 3 moves from a watch item to a build; the
> inventory row and non-goals below are amended to match.

## Why now

This operator runs in a regulated banking environment (SOX 404, PCI-DSS,
Basel III cyber-risk). The external deadlines are no longer abstract:

- **NIST IR 8547** (transition to PQC standards): ECDSA, RSA and EdDSA at
  112-bit classical security are *deprecated after 2030* and *disallowed
  after 2035*. Every DNSSEC algorithm bindy can configure today is on that
  list.
- **FIPS 203/204/205** (ML-KEM, ML-DSA, SLH-DSA) were finalized in August
  2024; the tooling wave (TLS hybrid key exchange, CBOM formats) is shipping
  now.
- **HNDL is a today-problem for confidentiality surfaces.** TSIG secrets,
  RNDC keys and zone data recorded off the wire today can be decrypted once
  a cryptographically relevant quantum computer (CRQC) exists. Signature
  surfaces (DNSSEC, cosign, commit signing) only break *after* a CRQC
  exists, so their deadline is softer, but key rollover and re-attestation
  take years at DNS scale, which is why readiness starts now.
- Regulators in this environment (DORA ICT-risk, BCBS) increasingly ask for
  a crypto inventory and a migration plan as evidence, independent of the
  migration itself. Phase 0 is auditable output on its own.

## Crypto inventory (as of 2026-10-04, branch `refactor/workspace-crates`)

| # | Surface | Where | Algorithms today | Quantum exposure | Migration path |
|---|---------|-------|------------------|------------------|----------------|
| 1 | DNSSEC zone signing | `dnssec-policy` block rendered by `crates/bindy/src/bind9_resources.rs` (`DEFAULT_DNSSEC_ALGORITHM = "ECDSAP256SHA256"`); `DnssecConfig.algorithm` free-token field in `crates/bindy-api/src/crd.rs` | ECDSAP256SHA256 (13) default; ECDSAP384SHA384 (14), RSASHA256 (8) documented; ED25519 (15) / ED448 (16) pass through untested | Signature forgery after CRQC; no HNDL (signatures are not confidentiality) | **Unblocked 2026-12-07** on the BIND9 development branch: ML-DSA-44 (alg 18) from BIND 9.21.28, built against OpenSSL 3.5+. Phase 3 builds the opt-in path; stable-release support and parent-zone acceptance are still watch items |
| 2 | TSIG / RNDC keys | `RndcAlgorithm` enum in `crates/bindy-api/src/crd.rs` (HMAC-SHA1 through HMAC-SHA512, default HMAC-SHA256) | HMAC (symmetric) | Grover halves effective strength; HMAC-SHA256 with a 256-bit secret remains safe | Phase 1: deprecate SHA-1/SHA-224 variants, document minimum secret entropy |
| 3 | Control-plane TLS (operator → bindcar, operator → kube API, Scout remote mode) | rustls 0.23 with the **aws-lc-rs** provider since 2026-12-29 (ADR-0033; was ring), installed process-wide in `crates/bindy/src/main.rs`; bindcar on aws-lc-rs too (bindcar #176); `BindcarTlsConfig` CRD surface (roadmap 25) | Hybrid `X25519MLKEM768` offered first, X25519 / P-256 / P-384 ECDHE fallback, classical certificates | **HNDL mitigated** to bindcar (PQC-only listener, bindcar ADR-0003); applies to API servers without ML-KEM | Phase 2: bindy side done (ADR-0033); remaining: negotiated-group metric and e2e assertion (M-82) |
| 4 | Zone transfer (AXFR/IXFR) authentication | BIND9, keys from surface 2 | TSIG HMAC | Same as surface 2 | Covered by Phase 1; transfer *confidentiality* rides on mesh/TLS (surface 3/6) |
| 5 | Supply chain: image/SBOM attestation, provenance, commit signing | ADR-0010 pipeline (cosign/sigstore, SLSA Build L3), GPG-signed commits (threat-model M-33/M-34) | ECDSA (sigstore), RSA/EdDSA (GPG) | Forgery after CRQC; long-lived attestations outlive the algorithms that signed them | Phase 4: blocked on sigstore/GitHub PQC support; plan re-attestation |
| 6 | In-mesh mTLS | Linkerd (environment, not bindy code) | Linkerd supports hybrid post-quantum key exchange in current releases | HNDL applies to meshed hops | Ops note in docs; verify the mesh profile enables it. Not a bindy code change |
| 7 | Secrets at rest | Kubernetes Secrets (TSIG/RNDC/TLS keys), etcd/kine encryption | Platform-dependent | Platform concern | Out of scope here; noted in the threat model as an environment assumption |

Two properties bindy already has, worth preserving deliberately:

- **Algorithm agility in the CRD.** `DnssecConfig.algorithm` is a validated
  free token (`^[A-Za-z0-9]{1,32}$`), not an enum. The day BIND9 accepts a
  PQC mnemonic in `dnssec-policy`, bindy passes it through with no CRD
  change. Do not "improve" this into a closed enum.
- **Rotation machinery exists.** Roadmap 07 shipped `dnssec-policy`-driven
  key lifetimes, DS extraction and `status.dnssec.nextKeyRollover` (ADR-0006
  as amended). An algorithm rollover is operationally the same machinery.

## Phases

Ordered by what is actionable now. Phases 0 to 2 are real work; phases 3 and
4 are agility plus watch items; phase 5 closes the loop. Per ADD, each phase
that is architecturally significant gets its own ADR before implementation;
this roadmap is the what/why, not the how.

### Phase 0: Cryptographic inventory as a release artifact (CBOM)

Builds on roadmap 15's SBOM pipeline. CycloneDX 1.6 defines cryptographic
asset properties (CBOM); emit one per release so the inventory above stops
being a hand-maintained table.

**Complete 2026-10-04 (ADR-0011).** What landed, where it diverged from the
original wording:

- [x] Evaluated tooling (2026-10-04): no crypto-asset scanner exists for
      Rust (CBOMkit is Java/Python; system scanners target hosts), so the
      CBOM is **curated**: `cbom/bindy-cbom.template.cdx.json` +
      `scripts/cbom.sh`, which stamps serial/timestamp/version and injects
      crypto-library versions from `Cargo.lock` (a dropped crypto dep fails
      the build). Decision recorded in ADR-0011, not an ADR-0010 amendment
- [x] **One CBOM per release** (`bindy-cbom.cdx.json`), not per binary and
      image: the crypto inventory is platform-independent. `cbom` job in
      `build.yaml` (required by `ci-gate`), daily re-stamp in `sbom.yml`;
      ships as a release asset and is a SLSA provenance subject via the
      existing `sbom-*` globs. Per-artifact `attest-sbom` binding is an
      ADR-0011 follow-up
- [x] Docs page `docs/src/security/pqc-readiness.md` (inventory, posture,
      verification commands, timeline anchors); threat model v1.9 pass:
      M-39 (implemented), M-40 (planned), accepted risk 8 (HNDL)
- [x] CHANGELOG + `ROADMAPS.md` row update

### Phase 1: Symmetric hygiene (TSIG/RNDC)

HMAC is PQ-safe at adequate hash and secret sizes; the work is retiring the
legacy tail, not replacing the primitive.

- [ ] Deprecate `HmacSha1` and `HmacSha224` in `RndcAlgorithm`: rustdoc
      deprecation notes, a Warning event or status condition when a resource
      uses them, and a migration note in `docs/src/`
- [ ] Document the minimum secret entropy (256 bits for HMAC-SHA256) where
      key generation and `secret_ref` are documented; verify
      operator-generated secrets already meet it
- [ ] Decide (ADR) whether removal of the deprecated variants is a breaking
      CRD change worth scheduling, and if so for which release
- [ ] Mirror any guidance into the bindcar docs if its TSIG surface repeats it

### Phase 2: Hybrid post-quantum key exchange on control-plane TLS

The one HNDL-exposed surface bindy fully controls. `X25519MLKEM768` is the
deployed-at-scale hybrid group; rustls supports it, but **not** through the
ring provider that both bindy (`main.rs` process-default) and bindcar pin
today. The provider choice was deliberate (the Cargo.toml comment excludes
aws-lc-rs to keep C/assembly out of the graph), so this is an ADR-shaped
trade-off, not a feature flag:

**Forcing function (2026-12-07).** rustls 0.23.48 deprecates
`rustls::crypto::ring::default_provider` with the note "no support for
post-quantum algorithms". `crates/bindy/src/main.rs` installs exactly that
provider, so once the lockfile moves to 0.23.48 (already the case in the
working tree, via the kube 5.3 upgrade), `cargo clippy -D warnings` fails.
bindcar pins the same provider and will hit the same warning. An
`#[allow(deprecated)]` at the call site is a stopgap that buys time but
must cite this phase. The ADR below is no longer optional.

**Stopgap landed (2026-12-07).** Every caller now goes through
`bindy_controller_sdk::crypto::ring_provider()`, which carries the one
`#[allow(deprecated)]` and cites this phase. The process-default install in
`main.rs`, the bindcar client's `ClientConfig` and its certificate verifier,
and the test harnesses all use it. The ADR's provider swap is now a
one-function change, and the helper's tests pin the cipher suites to ring's
table so the swap cannot happen silently.

- [x] ADR: crypto-provider strategy for hybrid KEX. Options include
      aws-lc-rs as default provider, the `rustls-post-quantum` provider
      crate layered over ring, or staying on ring until it grows ML-KEM.
      Record the supply-chain trade-off explicitly; this reverses a
      documented decision, so the Cargo.toml comment and the ADR must agree.
      **Done 2026-12-29: [ADR-0033](../../docs/adr/0033-aws-lc-rs-crypto-provider-for-hybrid-pq-key-exchange.md)**
      chose aws-lc-rs as the only provider (kube, hickory, rustls-webpki
      switched with it; ring is no longer compiled). The Cargo.toml comment
      now says the same. Forced by bindcar ADR-0003 (#177): bindcar's TLS
      listener accepts only hybrid ML-KEM key exchange
- [x] Coordinate the same decision in bindcar (its rustls/tokio-rustls pins
      mirror bindy's); the server end must offer the group for the client
      end to matter. **Done 2026-12-30:** bindcar moved to aws-lc-rs (#176) and
      makes its listener PQC-only by default (#177, bindcar ADR-0003),
      released as bindcar v0.10.0; bindy's `DEFAULT_BINDCAR_IMAGE` moves to
      it in the same release as ADR-0033
- [x] Enable and prefer `X25519MLKEM768` for the bindy → bindcar client and
      verify the kube-client path tolerates it (kube API servers that do not
      support it must cleanly fall back to classical: hybrid is negotiated,
      not forced). **Done 2026-12-29 (ADR-0033):** rustls `prefer-post-quantum`
      makes it the first key share on every connection; in-memory handshake
      tests in `tls_client_tests.rs` prove a PQC-only server negotiates
      `X25519MLKEM768` and a classical-only server falls back to `X25519`.
      Live verification against a real API server folds into the
      observability item below
- [ ] Observability: log or export the negotiated group so "are we actually
      PQ on the wire" is answerable from metrics, then verify in the TLS
      e2e suite (`make tls-transport-test` / `e2e-tls`)
- [ ] Threat-model pass for this phase folds into Phase 5

### Phase 3: Post-quantum DNSSEC signing with ML-DSA-44

Originally "algorithm agility, watch item, not a build" (2026-10-04). Since
then BIND9 has added PQC signing, so this is now a build.

**Upstream state (checked 2026-12-07):**

| Item | State |
|------|-------|
| BIND9 main / 9.21 dev line | ML-DSA-44 (DNSSEC algorithm 18) in `dnssec-keygen`, `dnssec-signzone` and `dnssec-policy`, signing and validation, from **9.21.28** (ISC MR !12769, merged 2026-09-17). Needs BIND built against **OpenSSL 3.5 or newer** |
| BIND 9.20 (stable) | Backport ISC MR !13057 is still a **draft** (opened 2026-11-03, no commits yet) |
| Bindy default image | `DEFAULT_BIND9_VERSION = "9.18"` in `crates/bindy-api/src/constants.rs`: no ML-DSA. 9.21 is ISC's unstable development line, so not a production default in this environment |
| Standard | `draft-westerbaan-dnssec-mldsa` (individual draft, not an RFC). IANA has assigned algorithm 18 per the draft authors; confirm against the IANA DNSSEC algorithm registry before the adoption ADR |
| Sizes | Public key 1312 octets, signature 2420 octets: signed responses are considerably larger than ECDSA ones |
| Validators | Cloudflare 1.1.1.1 validates algorithm 18. Google Public DNS, Quad9 and OpenDNS do not yet; RFC 4035/6840 validators treat an unknown algorithm as unsigned (insecure), not bogus |
| Other schemes | FN-DSA (Falcon), SLH-DSA and Merkle Tree Ladder mode (`draft-kaizer-dnsop-ml-dsa-mtl-dnssec`, Verisign) are drafts and research forks (OQS-BIND) only; none is in BIND9 |

**What "higher" classical algorithms buy.** ECDSAP384SHA384 (14) and ED448
(16) raise *classical* strength over the ECDSAP256SHA256 default, and
ED25519/ED448 shrink signatures. None of them resists a CRQC: Shor's
algorithm breaks every elliptic-curve and RSA scheme regardless of key size.
They are worth supporting and testing, but they are not a PQC answer; only
algorithm 18 (or a later PQ scheme) is.

**3a. Agility and classical rehearsal (no new upstream needed):**

- [ ] Keep `DnssecConfig.algorithm` a pass-through token (guard with a test
      that asserts an unknown-to-bindy mnemonic reaches the rendered
      `dnssec-policy` block unmodified)
- [ ] Check the CRD pattern `^[A-Za-z0-9]{1,32}$` against the algorithm
      keyword BIND 9.21.28 actually accepts (from its ARM / `dnssec-keygen
      -h`; not yet confirmed). If the keyword contains a hyphen
      (`ML-DSA-44`), the pattern must widen: that is a CRD change, so
      `regen-crds` and the API reference follow. The numeric form `18` does
      match today; confirm whether `dnssec-policy` accepts numbers
- [ ] Add tests rendering `ED25519`, `ED448` and the ML-DSA keyword
      through `named_conf.rs` (an `ED25519` CRD validation test already
      exists in `crd_tests.rs`)
- [ ] Write the algorithm-rollover runbook using the roadmap 07 rotation
      machinery with a classical pair (ECDSAP256SHA256 to ECDSAP384SHA384)
      as the rehearsal; the PQC rollover is the same procedure with a
      different algorithm
- [ ] Verify large-response behavior while rehearsing: EDNS0 buffer size
      (1232 recommended), TCP fallback, and AXFR/IXFR sizes; this is where
      ML-DSA hurts first

**3b. bindcar readiness (bindcar repo, released before 3c):**

- [ ] DS extraction: `bindcar/src/dnssec.rs` computes the key tag (RFC 4034
      appendix B) and the SHA-256 DS digest (RFC 4509) in-process. Both are
      algorithm-agnostic for algorithm 18, but add fixture tests with a real
      1312-octet algorithm-18 DNSKEY and its DS as BIND generates them
- [ ] `rndc dnssec -status` parsing (`key: <tag> (<MNEMONIC>), CSK`): add a
      fixture from 9.21.28 output so the mnemonic BIND prints for algorithm
      18 round-trips into `status.dnssec`
- [ ] Release bindcar; bump bindy with the `upgrade-bindcar` skill

**3c. Opt-in ML-DSA-44 signing in bindy (ADR first):**

- [ ] ADR: opt-in PQC DNSSEC. Decide: (1) which BIND image is supported
      for algorithm 18 (a 9.21 dev image as experimental only, or wait for
      9.20 backport / 9.22 stable for production); (2) whether to document
      or validate the OpenSSL 3.5 requirement (e.g. surface `named -V`
      output or a status condition when the image cannot sign with the
      requested algorithm, instead of a silent BIND load failure);
      (3) single-algorithm vs. dual-algorithm signing (ECDSA plus ML-DSA
      on the same zone, so resolvers that do not validate algorithm 18
      still validate the ECDSA chain), and whether the CRD needs a second
      key entry to express it; (4) parent delegation: most parents and
      registries will not accept an algorithm-18 DS yet, so the supported
      deployment is internal zones with configured trust anchors, or a
      test parent
- [ ] CALM model update for any new contract surface, then TDD per ADD
- [ ] Examples: `examples/` gains an ML-DSA-44 `DNSZone` marked
      experimental, with the image requirement stated
- [ ] Prove on kind (chaos suite included): a 9.21.28+ image signs a zone
      with algorithm 18, bindcar returns the DS, a validating resolver
      (Unbound or BIND 9.21 with a trust anchor) returns AD for the zone,
      and secondaries transfer it. Then repeat the rehearsed rollover from
      ECDSAP256SHA256 to ML-DSA-44
- [ ] Docs: `docs/src/security/pqc-readiness.md` and the DNSSEC guide

**3d. Watch items** (revisit 2027-04, then every 6 months; also on any
of these events):

- [ ] ISC MR !13057 merged (9.20 backport) or a 9.22 stable release with
      ML-DSA: the trigger to move from "experimental" to "supported" in the
      ADR, and to reconsider `DEFAULT_BIND9_VERSION`
- [ ] The official `internetsystemsconsortium/bind9` image built against
      OpenSSL 3.5+ (not confirmed for any tag today)
- [ ] `draft-westerbaan-dnssec-mldsa` adoption by dnsop / RFC; IANA
      registry entry for algorithm 18
- [ ] Validator support at major public resolvers; TLD/registry acceptance
      of algorithm-18 DS records
- [ ] MTL mode, FN-DSA or SLH-DSA reaching BIND9 (smaller-signature
      alternatives to plain ML-DSA)

### Phase 4: Supply-chain signature migration (watch item)

Blocked upstream on sigstore and GitHub shipping PQC signing. The bindy-side
preparation is a plan, not code:

- [ ] Watch items (same revisit cadence as Phase 3): sigstore PQC roadmap,
      GitHub support for PQC commit-signing keys
- [ ] Document the re-attestation strategy: existing SLSA provenance and
      SBOM attestations (M-33/M-34) are signed classically; decide whether
      historical releases get re-attested or time-boxed as
      accepted risk when PQC signing lands
- [ ] Fold the decision into ADR-0010's lineage when actionable

### Phase 5: Threat model and docs closure

- [ ] Full threat-model pass: add a quantum-capable adversary to the actors,
      HNDL analysis per trust boundary, map each inventory row above to a
      mitigation or an accepted risk with a *Revisit when*; bump the header
      stamp per ADD
- [ ] `docs/src/security/pqc-readiness.md` kept current as phases land
      (created in Phase 0)
- [ ] Linkerd ops note (surface 6): document verifying hybrid KEX in the
      mesh profile for meshed bindy ↔ bindcar hops

## Non-goals

- Implementing PQC DNSSEC signing in bindy or bindcar: BIND9 signs,
  bindy configures it. Phase 3 only exposes and proves what BIND9 ships
- Building or maintaining a custom BIND9 image (e.g. an OQS-BIND fork) to
  get PQC signing ahead of ISC: Phase 3 uses ISC's own images
- PQC for DNS *query* privacy (DoT/DoH): bindy does not terminate those
- Replacing HMAC-based TSIG with something asymmetric: symmetric TSIG is
  already the PQ-safe part of the stack
- Kubernetes-platform concerns (etcd encryption, kubelet TLS): environment
  assumptions, recorded in the threat model, not bindy work

## Dependencies and ordering

- Phase 0 depends on roadmap 15's SBOM pipeline (shipped through phase 6)
- Phase 2 interacts with roadmap 25/26 TLS surfaces and requires a matching
  bindcar release; sequence it behind the live-cluster TLS verification that
  roadmap 25 still has open
- Phase 3's rehearsal rollover wants a live cluster with a delegated test
  zone; pairs naturally with the roadmap 26 live-zone DNSSEC follow-ups
- Phase 3b (bindcar) must release before 3c's kind proof; 3c's ADR must
  precede any CRD change from the 3a pattern check
- Threat-model accepted risk 8 names "any upstream ships PQC support" as a
  revisit trigger. ML-DSA-44 in BIND 9.21.28 fires it for the DNSSEC
  surface: Phase 3c's threat-model pass re-scopes that risk
- Phases 3d and 4 produce no code until upstream moves; they must not be
  closed as "done", only re-triaged at each revisit date

## References

- NIST IR 8547: Transition to Post-Quantum Cryptography Standards
- FIPS 203 (ML-KEM), FIPS 204 (ML-DSA), FIPS 205 (SLH-DSA)
- CNSA 2.0 timeline (NSA, for the strictest-deadline comparison)
- CycloneDX 1.6 CBOM specification
- IETF dnsop working group: PQC DNSSEC drafts and research
- `draft-westerbaan-dnssec-mldsa` (ML-DSA for DNSSEC, algorithm 18)
- `draft-kaizer-dnsop-ml-dsa-mtl-dnssec` (ML-DSA in Merkle Tree Ladder mode)
- ISC BIND9 MR !12769 (ML-DSA-44, merged to main, 9.21.28) and !13057
  (9.20 backport, draft); BIND 9.21 release notes
- rustls post-quantum documentation (`X25519MLKEM768`, provider model)
- Internal: ADR-0006 (DNSSEC), ADR-0010 (SBOM/provenance), roadmaps 07, 15,
  25, 26; threat model v1.7
