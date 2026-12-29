# 0031: Zone name ownership

- **Status:** Proposed
- **Date:** 2026-12-29
- **Deciders:** Erick Bourgeois
- **Related:** Extends the duplicate-zone rule in `crates/bindy-controller-zone/src/dnszone/validation.rs`; builds on [ADR-0016](0016-event-driven-reconciliation.md) (event-driven reconciliation) and [ADR-0019](0019-zone-transfer-peers-follow-pods.md) (zones follow their pods)

## Context

A `DNSZone` names a zone (`spec.zoneName`) and selects the instances that
serve it. When two `DNSZone`s name the same zone, the oldest wins and the
other is marked a duplicate. DNS names compare case-insensitively
(RFC 4343), so that comparison ignores ASCII case and a trailing root dot,
and a losing `DNSZone`'s deletion leaves BIND alone (both landed
2026-12-29). Three questions about who owns a name are still open:

1. **Scope of competition.** Every `DNSZone` in the cluster competes for a
   name, even one that selects no instance. A name is claimed cluster-wide
   by whoever creates it first, whether or not they serve it.
2. **Nested zones.** A zone that is a strict subdomain of another
   (`app.example.com` under `example.com`) is not a duplicate, but BIND
   answers from the most specific zone it hosts. On an instance shared by
   two namespaces, the child zone's owner answers for names the parent's
   owner expected to control.
3. **Leaving an instance.** A zone is removed from BIND only when its
   `DNSZone` is deleted. If its selector stops matching an instance, the
   instance's grant (`bindy.firestoned.io/allow-zone-namespaces`) is
   withdrawn, or `zoneName` is edited, the zone stays loaded on the
   instances it was on until their pods are recreated.

## Decision

1. **Canonical names.** `spec.zoneName` must be lowercase with no trailing
   dot: a CRD pattern plus the CEL rule `self == self.lowerAscii()`. The
   case-insensitive comparison stays as the defense for objects admitted
   before the rule.
2. **Immutable names.** CEL `self.zoneName == oldSelf.zoneName`. Renaming a
   zone is a delete and a create.
3. **Competition only where zones meet.** Two `DNSZone`s contend for a name
   only if they select at least one common instance. A `DNSZone` that
   selects nothing claims nothing.
4. **Nested zones need the parent owner's consent.** A `DNSZone` whose name
   is a strict subdomain of a zone owned by another namespace, on any
   instance both select, is refused (`Ready=False`,
   reason `ParentZoneOwnedElsewhere`) unless the parent `DNSZone` carries
   `bindy.firestoned.io/delegate-subzones-to: <namespace list>`.
5. **Zones follow their selection.** `DNSZone.status.bind9Instances`
   already lists the instances serving the zone. A reconcile that finds an
   instance in that list no longer selected or no longer granted removes the
   zone from it, then drops it from the list. The finalizer removes the zone
   from every listed instance, not only the currently selected ones. This
   makes true what the `bind9InstancesFrom` rustdoc already promises
   ("removes zone configuration from instances that no longer match").

## Consequences

- A name is held only by a zone that serves it, and a nested zone exists
  only with the parent owner's consent.
- `zoneName` validation is breaking for objects that use upper case or a
  trailing dot: they fail on their next update. The migration guide gets a
  step (`kubectl get dnszones -A` filtered on the pattern) before the rule
  ships.
- Removal is one bindcar call per dropped instance; status gains no field.
- Decision 4 needs the parent lookup indexed by suffix to stay cheap at
  thousands of zones.
- Not implemented. Requires CALM (no new nodes; the zone controller's
  relationships to instances gain a removal path), tests, docs, and the
  threat-model pass.
