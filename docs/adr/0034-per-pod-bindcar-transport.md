# 0034: Choose the bindcar transport per pod

- **Status:** Accepted
- **Date:** 2027-01-02
- **Deciders:** Erick Bourgeois
- **Amends:** [ADR-0004](0004-bindcar-tls-transport.md) (scheme selection moves from the instance's resolved spec to each target pod)
- **Related:** [ADR-0017](0017-zones-loaded-readiness-gate.md) (zones-loaded readiness gate), [ADR-0018](0018-staggered-bind9-rollouts.md) (staggered rollouts), [ADR-0030](0030-per-instance-bindcar-token-audience.md) (per-instance token audience)

## Context

ADR-0004 put the bindcar scheme on the `Bind9Manager`: the manager for an
instance carries the instance's resolved `bindcarConfig.tls`, and every call
it makes uses `https` when `tls.enabled` is true and `http` otherwise. That is
right once every pod of the instance runs the same template. It is wrong while
pods roll from one transport to the other, and turning TLS on or off always
rolls them.

On 2027-01-02 TLS was enabled on a running three-instance cluster (two
primaries, one secondary) with bindy 0.9.1:

1. The spec changed, so the operator spoke `https` to every pod at once,
   including pods still running the plaintext template.
2. ADR-0018 rolled the secondary first. Its new pod has a new IP, and the
   ADR-0017 gate admits it only after the primaries have been told to allow
   transfers to that IP: a write to the primaries.
3. The primaries had not rolled yet and served plaintext. The `https` write
   failed on every retry, the gate never opened, and the staggered roll never
   reached the primaries.

It was a deadlock, not a window. The same happens in the other direction:
turning TLS off on a cluster whose pods all serve TLS rolls one pod to
plaintext, and the operator, now speaking `http` to everything, cannot reach
the TLS pods to admit it. The e2e suite did not see either, because it only
creates clusters with TLS already on.

What the operator must know is how each pod's bindcar was started, not what
the spec will make the next pod.

## Options considered

### A. Keep one scheme per instance; order the rollout around it

Roll primaries before secondaries when the transport changes, or pause the
gate. The primaries' own gates then need the secondaries, and instances of
one cluster serve each other's zones, so no order works for every topology.
Rejected.

### B. Try `https`, fall back to `http` on failure (and the reverse)

Simple, and it unblocks the roll. It is also a downgrade any network-level
attacker can trigger by resetting the TLS handshake, after which the operator
sends its bindcar token in the clear. Rejected.

### C. Record the transport on the pod in an annotation

The pod template carries `bindy.firestoned.io/bindcar-tls: "true"`. Pod
annotations can be edited on a running pod, so anyone with `pods/patch` in the
namespace could remove it and get the token sent in plaintext. Rejected.

### D. Read the transport from the pod's container spec

bindcar serves TLS exactly when its container has `BIND_TLS_CERT` set (ADR-0004
sidecar wiring). A running pod's container environment cannot be changed, so
it states how that bindcar process was started. The operator already caches
every BIND9 pod (ADR-0017), so the lookup costs no API call.

## Decision

Option D.

1. **The scheme is chosen per target pod.** For a call to `<pod-ip>:<port>`,
   the manager looks the IP up among the instance's pods in the pod cache:
   `https` when that pod's bindcar container (`api`) sets `BIND_TLS_CERT`,
   `http` when it does not. If both a terminating and a live pod hold the
   IP, the live pod decides.
2. **Pods the cache does not know keep the old rule.** A pod not yet cached,
   or an endpoint that is not a pod IP, uses the instance's `tls.enabled` as
   before. An endpoint that names a scheme keeps it (unchanged from ADR-0004).
3. **No fallback.** The scheme never depends on whether a connection
   succeeds. A failed `https` call is an error, never retried over `http`.
4. **The trust anchor stays in the spec.** `https` calls verify against the
   instance's `tls.caBundle`, read whether `tls.enabled` is true or false. To
   turn TLS off, set `enabled: false` and keep `caBundle` (and `serverName`)
   until every pod has rolled; only then remove the block. A pod serving TLS
   with no `caBundle` in the spec is an error naming that fix.
5. **The downgrade is visible.** A plaintext call made while the instance's
   `tls.enabled` is true logs a warning naming the pod IP. It occurs only
   while pods roll.

## Consequences

- TLS can be turned on and off on a running cluster. During the roll each pod
  is reached on the transport it serves, so the zones-loaded gate admits each
  new pod and zone writes keep working; the "write window" the 0.9.1 guide
  described is gone too.
- Trust: a plaintext call is made to a pod only if that pod's spec says it
  serves plaintext. Creating such a pod in the instance namespace, with the
  instance's labels, needs `pods/create` there. That permission already lets a
  principal mount the sidecar's serving key and the RNDC Secret, so this adds
  no capability. Recorded in the threat model.
- The token is still sent over plaintext to pods that serve plaintext, as
  before TLS is on: ADR-0030 limits it to the instance's own bindcar audience.
- Turning TLS off is two steps (`enabled: false`, then remove the block), and
  the documentation says so. Removing the block at once still deadlocks, with
  an error that says why.
- Calls made before a new pod reaches the cache use the spec's rule and may
  fail once; the caller's retry picks up the cached pod.
- Managers without an instance (`Bind9Manager::new()`) have no pods to look up
  and behave as before.
- e2e covers turning TLS on and off on a running cluster that has a
  secondary.
