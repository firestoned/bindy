// Copyright (c) 2025 Erick Bourgeois, firestoned
// SPDX-License-Identifier: Apache-2.0

//! Global constants for the Bindy operator.
//!
//! This module contains all numeric and string constants used throughout the codebase.
//! Constants are organized by category for easy maintenance.

// ============================================================================
// API Constants
// ============================================================================

/// API version for all Bindy DNS CRDs
pub const API_VERSION: &str = "v1beta1";

/// Fully qualified API version (group/version)
pub const API_GROUP_VERSION: &str = "bindy.firestoned.io/v1beta1";

/// Kind name for `DNSZone` resource
pub const KIND_DNS_ZONE: &str = "DNSZone";

/// Kind name for `Bind9Cluster` resource
pub const KIND_BIND9_CLUSTER: &str = "Bind9Cluster";

/// Kind name for `ClusterBind9Provider` resource
pub const KIND_CLUSTER_BIND9_PROVIDER: &str = "ClusterBind9Provider";

/// Kind name for `Bind9Instance` resource
pub const KIND_BIND9_INSTANCE: &str = "Bind9Instance";

// ============================================================================
// DNS Protocol Constants
// ============================================================================

/// Standard DNS service port exposed externally
pub const DNS_PORT: u16 = 53;

/// DNS container port.
///
/// This is the port `named` binds inside the operand pod and the `targetPort`
/// of the DNS Service (which still exposes the standard [`DNS_PORT`] `53` to
/// clients). It is the **unprivileged** port `5353`, so non-root `named` binds
/// it without the `NET_BIND_SERVICE` capability.
///
/// Cross-pod zone transfers stay coherent because bindcar (`0.7.2`+) accepts
/// port-qualified endpoints (`<ip>:<port>`): the operator publishes secondary
/// `primaries` and primary `also-notify` entries as `<ip>:5353`, and sets
/// `NSUPDATE_PORT` on the bindcar sidecar so dynamic updates target this port.
/// `allow-transfer` remains a bare-IP ACL (port-agnostic). See `build_pod_spec`,
/// `render_listen_on`, and `crate::bind9::zone_ops`.
pub const DNS_CONTAINER_PORT: u16 = 5353;

/// Standard RNDC control port (non-privileged)
pub const RNDC_PORT: u16 = 9530;

/// Default bindcar HTTP API container port
pub const BINDCAR_API_PORT: u16 = 8080;

/// Default bindcar HTTP API service port (exposed via Kubernetes Service)
pub const BINDCAR_SERVICE_PORT: u16 = 80;

/// Default TTL for DNS records (5 minutes)
pub const DEFAULT_DNS_RECORD_TTL_SECS: i32 = 300;

/// TSIG fudge time in seconds (allows for clock skew)
pub const TSIG_FUDGE_TIME_SECS: u64 = 300;

// ============================================================================
// Kubernetes Health Check Constants
// ============================================================================

/// Liveness probe initial delay (wait for BIND9 to start)
pub const LIVENESS_INITIAL_DELAY_SECS: i32 = 30;

/// Liveness probe period (how often to check)
pub const LIVENESS_PERIOD_SECS: i32 = 10;

/// Liveness probe timeout
pub const LIVENESS_TIMEOUT_SECS: i32 = 5;

/// Liveness probe failure threshold
pub const LIVENESS_FAILURE_THRESHOLD: i32 = 3;

/// Readiness probe initial delay.
///
/// Short on purpose: a replacement BIND9 pod reaches its Service only once
/// Ready (and through the zones-loaded gate, ADR-0017), so this bounds how
/// fast a lost pod is back in service. A failed readiness probe restarts
/// nothing, so probing early costs only a TCP connect / local HTTP call.
pub const READINESS_INITIAL_DELAY_SECS: i32 = 2;

/// Readiness probe period. With [`READINESS_FAILURE_THRESHOLD`] it also sets
/// how fast a failing pod leaves its Service (3 x 2 s).
pub const READINESS_PERIOD_SECS: i32 = 2;

/// Readiness probe timeout
pub const READINESS_TIMEOUT_SECS: i32 = 3;

/// Readiness probe failure threshold
pub const READINESS_FAILURE_THRESHOLD: i32 = 3;

// ============================================================================
// Graceful Shutdown Constants
// ============================================================================

/// How long the bind9 container's preStop hook waits before letting `named`
/// receive SIGTERM.
///
/// Kubernetes marks a terminating Pod's endpoint `terminating` and signals
/// the container **in parallel**, and the endpoint stays `serving` until the
/// Pod's `Ready` condition turns `False`. The operator closes the
/// zones-loaded gate at the start of termination (ADR-0017 decision 6), so
/// `Ready` turns `False` at once and kube-proxy and the load balancer move
/// traffic away; the drain keeps `named` answering meanwhile.
///
/// The value covers, from the start of termination: the kubelet and
/// EndpointSlice update (under a second), kube-proxy's sync (about a second),
/// a MetalLB layer-2 re-announcement and its gratuitous ARP ("a few seconds"),
/// and one stub-resolver retry interval (5 s by default) for a query already
/// in flight to this pod.
pub const BIND9_PRESTOP_DRAIN_SECS: u32 = 10;

/// Grace period for a terminating BIND9 Pod.
///
/// Must exceed [`BIND9_PRESTOP_DRAIN_SECS`], or the kubelet SIGKILLs the
/// container part-way through the drain and the hook accomplishes nothing. The
/// remaining budget lets `named` finish in-flight queries and write out its
/// journals.
pub const BIND9_TERMINATION_GRACE_PERIOD_SECS: i64 = 45;

/// How many operand Pods of one cluster+role may be voluntarily disrupted at once.
///
/// Expressed as `maxUnavailable` on the PodDisruptionBudget, not `minAvailable`:
/// a single-primary cluster with `minAvailable: 1` can never release its Pod,
/// which hangs `kubectl drain` instead of protecting anything.
pub const MAX_UNAVAILABLE_OPERANDS: i32 = 1;

// ============================================================================
// Zones-loaded readiness gate (ADR-0017)
// ============================================================================

/// The Pod condition type every BIND9 pod lists in `spec.readinessGates`.
///
/// Kubernetes reports the pod `Ready` only once this condition is `True`. The
/// operator's zones-loaded gate controller sets it after loading every live
/// zone that selects the pod's instance onto the pod, so a replacement pod
/// enters its Service only when it can answer for those zones.
pub const ZONES_LOADED_CONDITION_TYPE: &str = "bindy.firestoned.io/zones-loaded";

/// Gate reason: every live zone selecting the instance is loaded on the pod.
pub const ZONES_LOADED_REASON_LOADED: &str = "ZonesLoaded";

/// Gate reason: the pod is admitted with every zone it could load; the zones
/// it could not load are served by no other pod of its instance either, so
/// holding the pod back would protect nothing (ADR-0017).
pub const ZONES_LOADED_REASON_PARTIAL: &str = "ZonesPartiallyLoaded";

/// Gate reason: no live zone selects the pod's instance, nothing to load.
pub const ZONES_LOADED_REASON_NO_ZONES: &str = "NoZones";

/// Gate reason: the operator is loading the pod's zones.
pub const ZONES_LOADED_REASON_LOADING: &str = "ZonesLoading";

/// Gate reason: loading at least one zone onto the pod failed; retried with
/// backoff.
pub const ZONES_LOADED_REASON_FAILED: &str = "ZonesLoadFailed";

/// Gate reason: the pod is terminating, so the operator closed its gate at
/// the start of its termination; its `Ready` condition turns `False` at once
/// and traffic moves to the remaining Ready pods while `named` drains
/// (ADR-0017 decision 6).
pub const ZONES_LOADED_REASON_TERMINATING: &str = "PodTerminating";

/// Gate reason: the pod's `Bind9Instance` is not in the operator's cache yet.
pub const ZONES_LOADED_REASON_INSTANCE_UNKNOWN: &str = "InstanceUnknown";

/// The Pod condition Kubernetes sets when every container of the pod is ready,
/// independent of readiness gates.
pub const POD_CONDITION_CONTAINERS_READY: &str = "ContainersReady";

/// The status value of a condition that holds.
pub const CONDITION_STATUS_TRUE: &str = "True";

/// The status value of a condition that does not hold.
pub const CONDITION_STATUS_FALSE: &str = "False";

/// The status value of a condition whose state could not be determined.
pub const CONDITION_STATUS_UNKNOWN: &str = "Unknown";

// ============================================================================
// Leader Election Constants
// ============================================================================

/// Default leader election lease duration (15 seconds)
pub const DEFAULT_LEASE_DURATION_SECS: u64 = 15;

/// Default leader election renew deadline (10 seconds)
pub const DEFAULT_LEASE_RENEW_DEADLINE_SECS: u64 = 10;

/// Default leader election retry period (2 seconds)
pub const DEFAULT_LEASE_RETRY_PERIOD_SECS: u64 = 2;

/// Sustained request rate of the leader election's own Kubernetes client.
///
/// The lease renewals go through a client of their own, so a burst of
/// controller requests queued behind the shared client's rate limit
/// ([`KUBE_CLIENT_QPS`]) cannot delay a renewal past the lease. A renewal
/// every retry period needs well under one request a second.
pub const LEASE_CLIENT_QPS: f32 = 5.0;

/// Burst size of the leader election's own Kubernetes client.
pub const LEASE_CLIENT_BURST: u32 = 5;

// ============================================================================
// BIND9 Version Constants
// ============================================================================

/// Default BIND9 version tag
pub const DEFAULT_BIND9_VERSION: &str = "9.18";

/// `ServiceAccount` name for BIND9 pods
pub const BIND9_SERVICE_ACCOUNT: &str = "bind9";

/// `MALLOC_CONF` environment variable value for BIND9 containers
///
/// Optimizes jemalloc memory decay for containerized environments:
/// - `dirty_decay_ms:0` - Immediately return dirty pages to OS
/// - `muzzy_decay_ms:0` - Immediately return muzzy pages to OS
///
/// This enables more aggressive memory reclamation in environments where
/// memory pressure is monitored closely.
pub const BIND9_MALLOC_CONF: &str = "dirty_decay_ms:0,muzzy_decay_ms:0";

/// UID for running BIND9 and bindcar containers as non-root
///
/// This UID corresponds to the 'bind' or 'named' user in most BIND9 images.
/// Running as non-root improves container security by following the principle
/// of least privilege.
pub const BIND9_NONROOT_UID: i64 = 101;

// ============================================================================
// Bindcar Container Constants
// ============================================================================

/// Default bindcar sidecar container image
///
/// This is the default image used for the bindcar HTTP API sidecar container
/// when no image is specified in the `BindcarConfig` of a `Bind9Instance`,
/// `Bind9Cluster`, or `ClusterBind9Provider`.
pub const DEFAULT_BINDCAR_IMAGE: &str = "ghcr.io/firestoned/bindcar:v0.10.0";

// ============================================================================
// Bindcar Authentication Constants (Mode B: TokenReview)
// ============================================================================

/// `ServiceAccount` name the bindy operator runs as.
///
/// Under bindcar `0.7.0` Mode B (TokenReview), the operator presents its own SA
/// token to the bindcar HTTP API, and bindcar validates the token's subject
/// against its `BIND_ALLOWED_SERVICE_ACCOUNTS` allow-list. That allow-list must
/// therefore name **this** (the caller's) SA, not the operand `bind9` SA.
pub const OPERATOR_SERVICE_ACCOUNT: &str = "bindy";

/// Default namespace the bindy operator runs in.
///
/// Used as a fallback when the `POD_NAMESPACE` environment variable is not set
/// while composing the `BIND_ALLOWED_SERVICE_ACCOUNTS` value for the bindcar
/// sidecar.
pub const DEFAULT_OPERATOR_NAMESPACE: &str = "bindy-system";

/// Audience that operator tokens must carry for bindcar `0.7.0` TokenReview.
///
/// bindcar verifies `status.audiences` against `BIND_TOKEN_AUDIENCES`
/// (default `bindcar`). The operator projects a token with this audience (see
/// `deploy/operator/deployment.yaml`) and the sidecar is configured with the
/// matching `BIND_TOKEN_AUDIENCES`.
pub const BINDCAR_TOKEN_AUDIENCE: &str = "bindcar";

/// Writable temporary directory mounted into the bindcar sidecar.
///
/// Under Pod Security Admission `restricted` the sidecar runs with
/// `readOnlyRootFilesystem: true`, but bindcar writes a `0600` TSIG key file for
/// `nsupdate -k`. A memory-backed `emptyDir` is mounted here and `TMPDIR` points
/// at it.
pub const BINDCAR_TMP_PATH: &str = "/tmp";

// ============================================================================
// Container Name Constants
// ============================================================================

/// Name of the BIND9 container in the pod
pub const CONTAINER_NAME_BIND9: &str = "bind9";

/// Name of the bindcar API sidecar container in the pod
pub const CONTAINER_NAME_BINDCAR: &str = "api";

// ============================================================================
// Runtime Constants
// ============================================================================

/// Number of worker threads for Tokio runtime
pub const TOKIO_WORKER_THREADS: usize = 4;

// ============================================================================
// Metrics Server Constants
// ============================================================================

/// Port for Prometheus metrics HTTP server
pub const METRICS_SERVER_PORT: u16 = 8080;

/// Path for Prometheus metrics endpoint
pub const METRICS_SERVER_PATH: &str = "/metrics";

/// Bind address for metrics HTTP server
pub const METRICS_SERVER_BIND_ADDRESS: &str = "0.0.0.0";

// ============================================================================
// Cross-namespace Zone Targeting Constants
// ============================================================================

/// Annotation key on `Bind9Instance` that lists namespaces from which a
/// `DNSZone` (in a *different* namespace) is permitted to target this
/// instance via `spec.bind9InstancesFrom` selectors.
///
/// **F-003 mitigation.** A label-selector match alone is not enough to
/// enrol a cross-namespace `Bind9Instance` in a zone: the platform admin
/// who owns the instance must also annotate it with the zone's namespace.
/// Same-namespace targeting (zone and instance in the same namespace) is
/// always permitted and does not require this annotation.
///
/// Value format: comma-separated list of namespace names. The literal
/// value `*` re-enables the pre-F-003 cluster-wide behaviour for
/// platform admins who explicitly accept the risk.
///
/// Examples:
/// - `"tenant-a,tenant-b"`: only zones in tenant-a or tenant-b may
///   claim this instance.
/// - `"*"`: any namespace may claim (back to pre-F-003 behaviour).
/// - annotation absent: only same-namespace zones may claim.
///
/// Why an annotation rather than a CRD field on `ClusterBind9Provider`?
/// The platform-admin contract for a cluster-wide operator is "platform
/// admin labels their instances; tenants match those labels." The
/// security gate must live on the side the tenant cannot forge, i.e.
/// metadata on the platform-owned `Bind9Instance`, and an annotation
/// keeps the admin's mental model intact without requiring tenants to
/// add a `clusterRef` they had no reason to set previously.
pub const ANNOTATION_ALLOW_ZONE_NAMESPACES: &str = "bindy.firestoned.io/allow-zone-namespaces";

/// Wildcard value for [`ANNOTATION_ALLOW_ZONE_NAMESPACES`] meaning "any
/// namespace may target this instance." Use with care; restores the
/// pre-F-003 cluster-wide behaviour.
pub const ALLOW_ZONE_NAMESPACES_WILDCARD: &str = "*";

// ============================================================================
// RNDC Key Rotation Constants
// ============================================================================

/// Annotation key for RNDC key creation timestamp (ISO 8601 format)
///
/// Tracks when the current RNDC key was created or last rotated.
/// Used by the rotation reconciler to determine when rotation is due.
///
/// Example value: `"2025-01-26T10:00:00Z"`
pub const ANNOTATION_RNDC_CREATED_AT: &str = "bindy.firestoned.io/rndc-created-at";

/// Annotation key for RNDC key rotation timestamp (ISO 8601 format)
///
/// Tracks when the RNDC key should be rotated next.
/// Calculated as: `created_at + rotate_after`
///
/// Only present when `auto_rotate` is enabled.
///
/// Example value: `"2025-02-25T10:00:00Z"` (30 days after creation)
pub const ANNOTATION_RNDC_ROTATE_AT: &str = "bindy.firestoned.io/rndc-rotate-at";

/// Annotation key for RNDC key rotation count
///
/// Tracks the number of times the RNDC key has been rotated.
/// Starts at `0` for newly-created keys and increments on each rotation.
///
/// Example value: `"5"` (key has been rotated 5 times)
pub const ANNOTATION_RNDC_ROTATION_COUNT: &str = "bindy.firestoned.io/rndc-rotation-count";

/// Annotation key for tracking pod restarts after RNDC rotation
///
/// Added to Deployment pod template to trigger rolling restart when RNDC key is rotated.
/// Value is the timestamp when rotation occurred (ISO 8601 format).
///
/// Example value: `"2025-01-26T10:30:00Z"`
pub const ANNOTATION_RNDC_ROTATED_AT: &str = "bindy.firestoned.io/rndc-rotated-at";

/// Annotation on a `Bind9Instance` that requests an immediate RNDC key rotation.
///
/// Any non-blank value is a request; changing the value requests another one.
/// The operator replaces the generated `{instance}-rndc-key` and rolls the
/// instance's pods, whether or not `rndcKey.autoRotate` is set. This is the
/// procedure for a suspected key compromise. It does not apply to a
/// `rndcKey.secretRef` key, which the operator mirrors but does not own.
///
/// Example value: `"2026-12-29T10:00:00Z"` or `"incident-42"`
pub const ANNOTATION_RNDC_ROTATE_REQUEST: &str = "bindy.firestoned.io/rotate-rndc-key";

/// Annotation on the RNDC `Secret` recording the last
/// [`ANNOTATION_RNDC_ROTATE_REQUEST`] value it was generated for, so one
/// request rotates the key once.
pub const ANNOTATION_RNDC_ROTATION_REQUEST_SERVED: &str =
    "bindy.firestoned.io/rndc-rotation-request-served";

/// The name of every RNDC key bindy writes, generated or mirrored from a
/// `rndcKey.secretRef` (ADR-0023): the only key `named.conf`'s control
/// channel accepts, rendered once into the cluster-shared configuration.
pub const RNDC_OPERATOR_KEY_NAME: &str = "bindy-operator";

/// Annotation on an `{instance}-rndc-key` Secret mirrored from a
/// `rndcKey.secretRef` (ADR-0023): the name of the source Secret.
///
/// A Secret carrying it is never rotated, and an instance that switches back
/// to a generated key replaces it with a fresh one.
///
/// Example value: `"bindy-corp-rndc"`
pub const ANNOTATION_RNDC_SOURCE_SECRET: &str = "bindy.firestoned.io/rndc-source-secret";

/// Annotation on an `{instance}-rndc-key` mirror: the `resourceVersion` of
/// the source Secret it was written from (ADR-0024). The reconcile fast path
/// compares it with the source's metadata, so it never reads key material to
/// learn whether the mirror is current.
pub const ANNOTATION_RNDC_SOURCE_VERSION: &str = "bindy.firestoned.io/rndc-source-version";

/// Minimum rotation interval in hours (1 hour)
///
/// RNDC keys cannot be rotated more frequently than once per hour.
/// This prevents infinite reconciliation loops and rate-limits rotation operations.
pub const MIN_ROTATION_INTERVAL_HOURS: u64 = 1;

/// Maximum rotation interval in hours (8760 hours = 365 days = 1 year)
///
/// RNDC keys must be rotated at least once per year for security compliance.
/// This is the upper bound for the `rotate_after` configuration.
pub const MAX_ROTATION_INTERVAL_HOURS: u64 = 8760;

/// Default rotation interval (720 hours = 30 days)
///
/// Default value for the `rotate_after` field when `auto_rotate` is enabled.
/// Balances security (regular rotation) with operational stability (not too frequent).
///
/// This is specified as a Go duration string: `"720h"`
pub const DEFAULT_ROTATION_INTERVAL: &str = "720h";

/// Minimum time between rotations in hours (1 hour)
///
/// Even if rotation is due (based on `rotate_at` timestamp), the reconciler
/// will not rotate a key if it was created or rotated within the last hour.
///
/// This prevents rapid successive rotations in edge cases (e.g., clock skew,
/// manual timestamp manipulation, reconciliation loops).
pub const MIN_TIME_BETWEEN_ROTATIONS_HOURS: i64 = 1;

// ============================================================================
// Kubernetes API Client Rate Limiting Constants
// ============================================================================

/// Kubernetes API client queries per second (sustained rate)
///
/// This matches kubectl default rate limits and has been tested at scale.
/// Prevents overwhelming the API server with too many requests.
/// Can be overridden via `BINDY_KUBE_QPS` environment variable.
pub const KUBE_CLIENT_QPS: f32 = 20.0;

/// Kubernetes API client burst size (max concurrent requests)
///
/// Allows temporary bursts above the QPS limit for reconciliation spikes.
/// Matches kubectl defaults for optimal API server behavior.
/// Can be overridden via `BINDY_KUBE_BURST` environment variable.
pub const KUBE_CLIENT_BURST: u32 = 30;

/// Deadline, in seconds, for one non-watch Kubernetes API request (ADR-0014).
///
/// Covers waiting for the response headers and reading the response body.
/// Watch requests are exempt: they are bounded by the server-side
/// `timeoutSeconds` and the kube-runtime watcher's idle timeout. 30 seconds
/// is the longest an admission webhook may take (the API server caps a
/// webhook's `timeoutSeconds` at 30); ordinary bindy requests complete in
/// well under a second, so this only fires on a stalled connection.
/// Can be overridden via `BINDY_KUBE_REQUEST_TIMEOUT_SECS` environment variable.
pub const KUBE_CLIENT_REQUEST_TIMEOUT_SECS: u64 = 30;

/// Page size for Kubernetes API list operations
///
/// Balances memory usage vs. number of API calls.
/// Limits each list response to 100 items, reducing memory pressure
/// when listing large resource sets (e.g., 1000+ `DNSZone`s).
///
/// With 100 items per page:
/// - 1000 resources = 10 API calls
/// - Memory usage remains constant (O(1) relative to total count)
/// - Reduces API server load per request
pub const KUBE_LIST_PAGE_SIZE: u32 = 100;

// ============================================================================
// User-volume Allow-list (F-001 mitigation)
// ============================================================================
//
// `Bind9Instance` and `Bind9Cluster` accept user-supplied `volumes` and
// `volumeMounts` fields that flow into the managed Pod spec. To prevent a
// namespace-tenant from mounting `hostPath`, `csi`, foreign Secrets, or any
// volume into a container the operator stamps with cluster-wide RBAC, we
// validate every user-supplied volume against the constants below before
// constructing the Pod. See `src/safe_volume.rs`.

/// Mount-path prefixes allowed for user-supplied `volumeMounts`.
///
/// Anything outside these prefixes is rejected at reconcile time. Operator-
/// managed mounts (`/etc/bind/...`, `/var/cache/bind`) are added by the
/// resource builder and bypass this check.
pub const ALLOWED_USER_MOUNT_PREFIXES: &[&str] = &["/data/", "/var/log/bind/"];

/// Required name prefix for any Secret that the user references via a
/// `secret:` volume. Prevents the user from mounting an arbitrary Secret
/// (including the operator's own credentials) into the BIND9/bindcar pod.
pub const ALLOWED_USER_SECRET_PREFIX: &str = "bindy-";

/// Required name prefix for any PVC that the user references via a
/// `persistentVolumeClaim:` volume. Same rationale as
/// [`ALLOWED_USER_SECRET_PREFIX`].
pub const ALLOWED_USER_PVC_PREFIX: &str = "bindy-";

/// Required name prefix for any ConfigMap that the user references via a
/// `configMap:` volume. Same rationale as [`ALLOWED_USER_SECRET_PREFIX`].
pub const ALLOWED_USER_CONFIGMAP_PREFIX: &str = "bindy-";

// ============================================================================
// Pod Placement / Topology Spreading
// ============================================================================
//
// Constants backing `spec.placement` (see `src/placement.rs`). The operator
// spreads DNS pods across failure domains so a single zone outage cannot take
// out every authoritative server at once.

/// Well-known Kubernetes node label identifying the availability zone.
///
/// Used as the default `topologyKey` when the user does not configure
/// `spec.placement.spread` explicitly. Clusters that label failure domains
/// differently (racks, cells, custom regions) override this per spread rule.
pub const TOPOLOGY_KEY_ZONE: &str = "topology.kubernetes.io/zone";

/// Default `maxSkew` for generated topology spread constraints.
///
/// A skew of 1 is the tightest useful value: it forces the scheduler to fill
/// every domain evenly before doubling up in any one of them.
pub const DEFAULT_SPREAD_MAX_SKEW: i32 = 1;

/// Maximum number of spread rules accepted on a single `placement.spread`.
///
/// Each rule becomes one `topologySpreadConstraint` on the Pod, and every
/// constraint multiplies scheduler work per scheduling attempt. The cap keeps
/// a malformed or hostile CR from degrading cluster-wide scheduling latency.
///
/// Kept in sync with the `maxItems` on `PlacementConfig::spread` in
/// `src/crd.rs`, which is what actually enforces the limit at admission. This
/// constant backs the reconcile-time backstop for clusters still running an
/// older CRD revision.
pub const MAX_SPREAD_RULES: usize = 8;

/// HTTP 404 Not Found.
///
/// Used to distinguish "this resource kind is not served by the cluster" from
/// a genuine failure, both when revoking multi-cluster credentials and when
/// detecting whether the Gateway API CRDs are installed.
pub const HTTP_NOT_FOUND: u16 = 404;

/// HTTP 409 Conflict.
///
/// The Kubernetes API answers a create of an object that already exists
/// (`AlreadyExists`) and a write against a stale `resourceVersion`
/// (`Conflict`) with this code.
pub const HTTP_CONFLICT: u16 = 409;

/// HTTP 403 Forbidden.
///
/// The Kubernetes API answers a request RBAC does not allow, and one an
/// admission policy denies with reason `Forbidden`, with this code.
pub const HTTP_FORBIDDEN: u16 = 403;

/// HTTP 422 Unprocessable Entity.
///
/// The Kubernetes API answers a request a ValidatingAdmissionPolicy denies
/// with its default reason (`Invalid`) with this code.
pub const HTTP_UNPROCESSABLE_ENTITY: u16 = 422;

/// Server-side apply field manager for every object the operator's
/// controllers own (`metadata.managedFields`). One value, so two controllers
/// writing the same object never split field ownership between names.
pub const CONTROLLER_FIELD_MANAGER: &str = "bindy-controller";
