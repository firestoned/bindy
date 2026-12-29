# 0030: Each bindcar accepts only a token minted for its own instance

- **Status:** Proposed
- **Date:** 2026-12-29
- **Deciders:** Erick Bourgeois
- **Related:** Narrows the bindcar authentication of [ADR-0004](0004-bindcar-tls-transport.md); complements [ADR-0023](0023-secretref-rndc-key-mirrored.md) (per-instance RNDC keys) and [ADR-0024](0024-secret-operations-audit-log.md) (audit events)

## Context

The operator calls every bindcar sidecar with one bearer token: the
ServiceAccount token projected at `/var/run/secrets/bindcar/token` with
audience `bindcar` (`deploy/operator/deployment.yaml`). Every sidecar is
rendered with `BIND_TOKEN_AUDIENCES=bindcar` and
`BIND_ALLOWED_SERVICE_ACCOUNTS=system:serviceaccount:<operator-ns>:bindy`
(`crates/bindy-bind9/src/bind9_resources/sidecar.rs`), and bindcar checks
both through TokenReview.

So the token is a bearer credential for the whole fleet: any party that
receives it can present it to every other instance's bindcar until it
expires. The operator sends it to whatever answers at an instance's bindcar
endpoint, and the image running there is partly chosen by the instance's
owner (`bindcarConfig.image`), bounded only by admission policy 15 and by
the operator's own checks. A credential whose blast radius is every
instance should not be handed to a process whose provenance is decided per
instance.

TokenReview returns the audiences a token was minted for, and the API
server mints tokens for any audience string through the TokenRequest API
(`serviceaccounts/token`, verb `create`). bindcar already accepts a list of
audiences in `BIND_TOKEN_AUDIENCES`. No bindcar change is needed to scope a
token to one instance.

## Decision

1. **One audience per instance.** The operator renders
   `BIND_TOKEN_AUDIENCES=bindcar.bindy.firestoned.io/<namespace>/<instance>`
   on each sidecar, in place of the shared `bindcar`.
2. **Tokens are requested, not projected.** The operator calls TokenRequest
   for its own ServiceAccount with that audience and an expiry of
   `BINDCAR_TOKEN_TTL` (10 minutes), caches the token per instance, and
   requests a new one when less than a third of its lifetime remains. The
   projected `bindcar` token and its volume are removed from the operator
   Deployment once every instance is on the new audience.
3. **RBAC.** The operator gains `create` on `serviceaccounts/token`, limited
   by `resourceNames` to its own ServiceAccount in its own namespace (a
   Role, not a ClusterRole). `bootstrap.rs`, `deploy/operator/rbac/` and the
   RBAC drift tests change together.
4. **Migration.** For one release the sidecar accepts both audiences
   (`bindcar,bindcar.bindy.firestoned.io/<ns>/<instance>`) so a rolling
   upgrade never strands a pod; the operator sends the per-instance token as
   soon as the Deployment it reads carries the new audience. The next
   release drops `bindcar`.
5. **A failed TokenRequest fails the call.** No fallback to any other token.
   The error is surfaced on the instance's `Ready` condition and counted in
   `bindy_bindcar_token_requests_total{result}`.
6. **Interim control, independent of this ADR:** the operator refuses to
   render a bindcar image outside the trusted registry prefixes admission
   policy 15 allows (`ghcr.io/firestoned/`, configurable), so the image rule
   holds even where the policy is not installed.

## Consequences

- A token captured at one sidecar is useless at every other one, and it
  expires within minutes rather than an hour.
- One TokenRequest per instance per refresh: for 500 instances and a
  10-minute TTL refreshed at two thirds, about 75 API calls a minute at
  steady state, inside the client rate limit of
  [ADR-0005](0005-client-side-kube-api-rate-limiting.md). The cache is
  in-memory; a restarted operator requests fresh tokens on first use.
- The operator gains the right to mint tokens for itself. Scoping it to its
  own ServiceAccount means it can mint nothing it could not already use.
- Out of scope: authenticating bindcar to the operator (that is the TLS of
  ADR-0004) and per-tenant operator identities.
- Not implemented. Requires CALM (operator to API server: TokenRequest),
  tests, docs, and the threat-model pass.
