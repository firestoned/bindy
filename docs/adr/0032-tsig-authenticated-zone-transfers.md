# 0032: Zone transfers between bindy instances are TSIG-authenticated

- **Status:** Proposed
- **Date:** 2026-12-29
- **Deciders:** Erick Bourgeois
- **Related:** Builds on [ADR-0007](0007-uniform-options-rendering-deny-by-default.md) (transfers denied by default), [ADR-0019](0019-zone-transfer-peers-follow-pods.md) (transfer peers follow pods) and [ADR-0023](0023-secretref-rndc-key-mirrored.md) (operator-owned key Secrets); renders through [ADR-0013](0013-validate-and-render-bind9-config-with-hornet.md)

## Context

Secondaries pull zones from primaries over AXFR/IXFR, and primaries send
NOTIFY to secondaries. Both are authorized by address only: the primary's
`allow-transfer` and the secondary's `primaries` list carry pod IPs
(`crates/bindy-bind9/src/bind9/zone_ops.rs`,
`crates/bindy-bind9/src/peers.rs`). Any process that can source traffic from
an allowed address, or answer at a primary's address, takes part in
replication; the content of a transfer is not authenticated.

`Bind9Cluster.spec.rndcSecretRefs` is documented as the key for
"authenticated zone transfers", but nothing reads it.

## Decision

1. **One transfer key per cluster.** The cluster controller generates a TSIG
   key (`hmac-sha256`) into an operator-owned Secret
   `<cluster>-transfer-key` in the cluster's namespace, with the same
   create, audit and rotation machinery as the RNDC key
   ([ADR-0023](0023-secretref-rndc-key-mirrored.md),
   [ADR-0024](0024-secret-operations-audit-log.md)). A `secretRef` may name
   an existing key instead.
2. **Rendered on both sides.** Primaries and secondaries mount the key and
   render it in `named.conf` (`key` statement), with a `server` block per
   peer that names it (`keys { <name>; };`). The primary's `allow-transfer`
   requires the key (`key <name>;`) in addition to the peer addresses; the
   secondary's `primaries` list carries `key <name>` per address, through
   bindcar's zone creation request.
3. **Rotation rolls primaries and secondaries together.** BIND accepts two
   keys under different names. Rotation renders the new key beside the old
   one, switches `server` blocks to the new name, then removes the old key
   once every pod has rolled.
4. **`rndcSecretRefs` is deprecated.** It gets a deprecation note in its
   rustdoc and a `Deprecated` condition when set, and the docs that describe
   it are corrected now, ahead of this ADR's implementation.
5. **External secondaries** listed in `allowTransfer` keep working by
   address until a cluster sets `transfers.requireTsig: true`.

## Consequences

- Replication between bindy pods no longer rests on the network position
  of the peer alone.
- One more Secret per cluster, mounted into every operand pod, and one more
  key to rotate. The admission policies that bound Secret mounts (07) need
  the new name pattern.
- bindcar must pass a key name with each `primaries` address; the zone
  creation request already carries `primaries`, so this is an additive
  field.
- Not implemented. Requires CALM (the primary to secondary transfer
  relationship gains TSIG), tests, docs, and the threat-model pass.
