# Enabling bindcar TLS

bindy talks to each BIND9 pod through its bindcar sidecar's HTTP API, and
every request carries a ServiceAccount token. With `bindcarConfig.tls` set,
the sidecar serves that API over HTTPS and the operator verifies the
sidecar's certificate against a CA you provide
([ADR-0004](https://github.com/firestoned/bindy/blob/main/docs/adr/0004-bindcar-tls-transport.md)).
bindcar 0.10 and later accept only TLS 1.3 with the hybrid post-quantum key
exchange `X25519MLKEM768`
([ADR-0033](https://github.com/firestoned/bindy/blob/main/docs/adr/0033-aws-lc-rs-crypto-provider-for-hybrid-pq-key-exchange.md)).

This page walks through turning TLS on for an existing `Bind9Cluster` with
cert-manager, checking it, and turning it off again.

## Before you start

- **Kubernetes 1.33 or later on the nodes** that run BIND9 pods. The kubelet
  probes the sidecar over HTTPS; kubelets built with Go 1.23 or older (before
  1.33) offer no ML-KEM group and the probe never passes
  ([Common Issues](common-issues.md#pod-never-becomes-ready-with-bindcar-tls-nokxgroupsincommon)).
  Distributions that build their own kubelet (k0s, k3s) follow the same rule
  through the Go version they use; `go version` on the kubelet binary tells you.
- **bindy 0.9.1 or later** to enable TLS on a cluster that is already running.
  Older operators patched the sidecar's TLS environment and pod volume but not
  its volume mount or readiness probe, so bindcar exited with
  `failed to read TLS certificate ... No such file or directory` and the
  rollout stalled. Clusters created with TLS already on were not affected.
- **cert-manager** (any supported release) or another way to write a
  `kubernetes.io/tls` Secret and keep it renewed.

## 1. Issue a dedicated CA and a sidecar certificate

The operator reaches each sidecar at its pod IP, which no certificate can
name. By default it therefore checks that the sidecar's certificate **chains to
your CA**, not that it matches the address it dialled. Any certificate from that
CA is accepted from any pod, so **use a CA that issues nothing but sidecar
certificates**. Do not point bindy at a general cluster issuer.

All objects live in the namespace of the BIND9 instances (`bindy-system`
here). Secret names starting with `bindy-` keep them clear of the admission
policies that restrict other Secret names.

```yaml
apiVersion: cert-manager.io/v1
kind: Issuer
metadata:
  name: bindy-bindcar-selfsigned
  namespace: bindy-system
spec:
  selfSigned: {}
---
apiVersion: cert-manager.io/v1
kind: Certificate
metadata:
  name: bindy-bindcar-ca
  namespace: bindy-system
spec:
  isCA: true
  commonName: bindy-bindcar-ca
  secretName: bindy-bindcar-ca
  duration: 87600h
  privateKey:
    algorithm: ECDSA
    size: 256
  issuerRef:
    name: bindy-bindcar-selfsigned
    kind: Issuer
---
apiVersion: cert-manager.io/v1
kind: Issuer
metadata:
  name: bindy-bindcar-ca
  namespace: bindy-system
spec:
  ca:
    secretName: bindy-bindcar-ca
---
apiVersion: cert-manager.io/v1
kind: Certificate
metadata:
  name: bindy-bindcar-tls
  namespace: bindy-system
spec:
  secretName: bindy-bindcar-tls
  commonName: bindcar
  dnsNames:
    - bindcar
    - bindcar.bindy-system.svc
  duration: 2160h
  renewBefore: 720h
  usages:
    - server auth
    - digital signature
  privateKey:
    algorithm: ECDSA
    size: 256
    rotationPolicy: Always
  issuerRef:
    name: bindy-bindcar-ca
    kind: Issuer
```

```sh
kubectl apply -f bindcar-pki.yaml
kubectl -n bindy-system wait --for=condition=Ready \
  certificate/bindy-bindcar-ca certificate/bindy-bindcar-tls --timeout=120s
```

One certificate serves every sidecar of the cluster: `secretName` is a single
Secret mounted into each pod.

### Where the operator reads the CA

`caBundle` names a ConfigMap or a Secret key holding the PEM CA certificate.
Three workable choices, best first:

| Source | Trade-off |
|---|---|
| A ConfigMap distributed by trust-manager | The operator reads no Secret at all. Needs trust-manager. |
| `ca.crt` of the sidecar Secret (`bindy-bindcar-tls`) | cert-manager's CA issuer writes the CA certificate there. The operator never reads the Secret holding the CA's private key. Used below. |
| `ca.crt` of the CA Secret (`bindy-bindcar-ca`) | Simplest, but every read loads the CA private key into the operator. |

Each read is recorded in the [Secret audit log](secret-audit-log.md) with
purpose `bindcar-ca`.

## 2. Turn TLS on

Set `tls` under `spec.global.bindcarConfig` (or on a role, an instance or a
`ClusterBind9Provider`: the most specific level that sets `tls` wins, and it is
taken whole, never merged field by field).

```yaml
# bindcar-tls.patch.yaml
spec:
  global:
    bindcarConfig:
      tls:
        enabled: true
        secretName: bindy-bindcar-tls
        caBundle:
          secretRef:
            name: bindy-bindcar-tls
            key: ca.crt
```

```sh
kubectl -n bindy-system patch bind9cluster <cluster> --type=merge \
  --patch-file bindcar-tls.patch.yaml
```

What happens next:

- Each instance's pods roll once, **one instance at a time**
  ([ADR-0018](https://github.com/firestoned/bindy/blob/main/docs/adr/0018-staggered-bind9-rollouts.md)).
  Each new pod stays out of its Service until its zones are loaded
  ([ADR-0017](https://github.com/firestoned/bindy/blob/main/docs/adr/0017-zones-loaded-readiness-gate.md)),
  so DNS answers continue throughout.
- The sidecar gains `BIND_TLS_CERT` and `BIND_TLS_KEY`, the key pair mounted
  read-only at `/etc/bindcar/tls`, and an HTTPS readiness probe.
- **The operator switches to HTTPS at once** for every instance of the
  cluster, while instances later in the queue still serve plaintext. Until
  each one has rolled, zone and record writes to it fail and are retried
  (`Failed to check if zone ... exists on endpoint`). Queries are not
  affected. Plan the change for a quiet period for DNS edits.

## 3. Check it

```sh
# Every sidecar rolled and Ready, probing over HTTPS
kubectl -n bindy-system get pods -l app=bind9
kubectl -n bindy-system get deploy -l app=bind9 \
  -o jsonpath='{range .items[*]}{.metadata.name} {.spec.template.spec.containers[?(@.name=="api")].readinessProbe.httpGet.scheme}{"\n"}{end}'

# The sidecar serves TLS, PQC-only
kubectl -n bindy-system logs deploy/<instance> -c api | grep -E 'listening|key exchange'
#   bind9 rndc api server listening on 0.0.0.0:8080 (TLS)
#   TLS key exchange: pqc-only (TLS 1.3, hybrid ML-KEM only; classical clients are refused)

# The operator reaches every sidecar over HTTPS: zones Ready, no errors
kubectl -n bindy-system get dnszones,bind9instances
kubectl -n bindy-system logs deploy/bindy --since=5m | grep -c ERROR
```

To prove the wire is encrypted, probe a sidecar from a pod with a client that
offers ML-KEM (curl on OpenSSL 3.5 or later; `curlimages/curl:8.24.0` works).
The HTTPS request answers and the plaintext one fails:

```sh
kubectl -n bindy-system run tls-probe --rm -i --restart=Never \
  --image=curlimages/curl:8.24.0 -- \
  curl -sSk https://<pod-ip>:8080/api/v1/health
kubectl -n bindy-system run plain-probe --rm -i --restart=Never \
  --image=curlimages/curl:8.24.0 -- \
  curl -sS --max-time 5 http://<pod-ip>:8080/api/v1/health
```

`-k` is deliberate: this checks encryption, not the chain, which is the
operator's job. A client without ML-KEM (curl on OpenSSL 3.3, for example)
fails the handshake, and bindcar logs `NoKxGroupsInCommon`.

## Certificate rotation

- **The sidecar certificate** renews on cert-manager's schedule. bindcar
  re-reads it every `reloadIntervalSeconds` (default 60), so the pods do not
  restart. Setting `reloadIntervalSeconds: 0` turns reloading off.
- **The CA** is re-read by the operator on every operation, so no restart is
  needed there either. cert-manager also renews the CA itself (after two
  thirds of its lifetime by default). With `caBundle` pointing at `ca.crt` of
  the sidecar Secret, that takes no action: cert-manager rewrites that `ca.crt`
  only when it reissues the sidecar certificate, so the CA the operator trusts
  and the certificate the sidecars serve always come from the same issuance.
  With any other bundle source (the CA Secret, a trust-manager ConfigMap),
  publish a bundle holding both the old and the new CA before the sidecar
  certificate is reissued, and drop the old CA afterwards.

## Turning TLS off

Remove the `tls` block. The pods roll again, one instance at a time, back to
plaintext, and the operator switches back to HTTP at once with the same
short window of retried writes.

```sh
kubectl -n bindy-system patch bind9cluster <cluster> --type=json \
  -p '[{"op":"remove","path":"/spec/global/bindcarConfig/tls"}]'
```

The cert-manager objects can stay; they are inert without the `tls` block.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| Pod `0/2` or `1/2`, sidecar logs `NoKxGroupsInCommon` from the node address | The kubelet predates Kubernetes 1.33 | Upgrade the nodes ([Common Issues](common-issues.md#pod-never-becomes-ready-with-bindcar-tls-nokxgroupsincommon)) |
| Sidecar exits: `failed to read TLS certificate from /etc/bindcar/tls/tls.crt: No such file or directory` | TLS enabled on a running cluster with bindy 0.9.0 or older | Remove the `tls` block, upgrade bindy, enable again ([Common Issues](common-issues.md#sidecar-exits-after-enabling-tls-failed-to-read-tls-certificate)) |
| Operator: `CA bundle Secret ... has no key "ca.crt"` | Wrong `caBundle` key, or an issuer that writes no `ca.crt` | Point `caBundle` at a key holding the PEM CA |
| Operator: certificate verification errors | The sidecar certificate is not from the CA in `caBundle` | Reissue from the dedicated CA, or fix `caBundle` |
| Operator: `bindcarConfig.tls.enabled is true but no caBundle is configured` | `caBundle` missing | The operator refuses plaintext fallback by design; add `caBundle` |
