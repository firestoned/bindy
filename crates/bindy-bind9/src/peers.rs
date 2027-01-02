// Copyright (c) 2025 Erick Bourgeois, firestoned
// SPDX-License-Identifier: Apache-2.0

//! The zone-transfer peer sets of a zone (ADR-0019).
//!
//! A zone served by primaries and secondaries names pods by IP in two places:
//! a primary's `allow-transfer` / `also-notify`, and a secondary's
//! `primaries`. BIND9 pods keep their zones on an `emptyDir` and get a new IP
//! whenever they are replaced, so these lists must follow the pods. This
//! module computes the lists a zone should carry *now*, from the shared BIND9
//! Pod store (no API call), and decides which side of the zone must be
//! refreshed against the lists last pushed (`status.transferPeers`).
//!
//! Everything here is pure: the caller hands in the store contents.

use crate::constants::{
    CONDITION_STATUS_TRUE, CONTAINER_NAME_BINDCAR, ZONES_LOADED_CONDITION_TYPE,
};
use crate::crd::{InstanceReference, ZoneTransferPeers};
use crate::labels::K8S_INSTANCE;
use k8s_openapi::api::core::v1::{Pod, Service};
use std::collections::HashMap;
use std::sync::Arc;

/// The `status.phase` of a pod whose containers have started.
pub const POD_PHASE_RUNNING: &str = "Running";

/// The bindcar environment variable naming its certificate. bindcar serves
/// TLS exactly when it is set (ADR-0004), so its presence on a pod's bindcar
/// container says how that pod is reached (ADR-0034).
pub const BINDCAR_TLS_CERT_ENV: &str = "BIND_TLS_CERT";

/// The `spec.clusterIP` value of a headless Service.
const HEADLESS_CLUSTER_IP: &str = "None";

/// Whether the pod's readiness gate (if it has one) admitted it: its zones are
/// loaded (ADR-0017). A pod without the gate predates it and counts as
/// admitted.
#[must_use]
pub fn pod_zones_admitted(pod: &Pod) -> bool {
    let gated = pod
        .spec
        .as_ref()
        .and_then(|spec| spec.readiness_gates.as_ref())
        .is_some_and(|gates| {
            gates
                .iter()
                .any(|gate| gate.condition_type == ZONES_LOADED_CONDITION_TYPE)
        });
    if !gated {
        return true;
    }
    pod.status
        .as_ref()
        .and_then(|status| status.conditions.as_ref())
        .is_some_and(|conditions| {
            conditions.iter().any(|condition| {
                condition.type_ == ZONES_LOADED_CONDITION_TYPE
                    && condition.status == CONDITION_STATUS_TRUE
            })
        })
}

/// Whether the pod is a live peer: it has an IP, is `Running` and is not
/// terminating. A terminating pod is leaving; naming it would leave a stale
/// entry behind the moment it is gone.
fn pod_is_live_peer(pod: &Pod) -> bool {
    if pod.metadata.deletion_timestamp.is_some() {
        return false;
    }
    let Some(status) = pod.status.as_ref() else {
        return false;
    };
    if status.pod_ip.as_deref().is_none_or(str::is_empty) {
        return false;
    }
    status.phase.as_deref() == Some(POD_PHASE_RUNNING)
}

/// The IPs of `instance`'s live pods, sorted and de-duplicated.
///
/// # Arguments
/// * `pods` - Every pod in the BIND9 Pod store
/// * `namespace` - The instance's namespace
/// * `instance_name` - The instance's name (the pods' `app.kubernetes.io/instance` label)
/// * `require_admitted` - Only pods the zones-loaded gate admitted (or that
///   carry no gate); used for transfer sources, which must hold every zone
///
/// # Returns
/// The pod IPs.
#[must_use]
pub fn peer_pod_ips(
    pods: &[Arc<Pod>],
    namespace: &str,
    instance_name: &str,
    require_admitted: bool,
) -> Vec<String> {
    let mut ips: Vec<String> = pods
        .iter()
        .filter(|pod| pod.metadata.namespace.as_deref() == Some(namespace))
        .filter(|pod| {
            pod.metadata
                .labels
                .as_ref()
                .and_then(|labels| labels.get(K8S_INSTANCE))
                .is_some_and(|name| name == instance_name)
        })
        .filter(|pod| pod_is_live_peer(pod))
        .filter(|pod| !require_admitted || pod_zones_admitted(pod))
        .filter_map(|pod| pod.status.as_ref()?.pod_ip.clone())
        .collect();
    ips.sort();
    ips.dedup();
    ips
}

/// The peer sets a zone should carry now (ADR-0019 decision 1).
///
/// # Arguments
/// * `pods` - Every pod in the BIND9 Pod store
/// * `primary_refs` - The zone's primary instances
/// * `secondary_refs` - The zone's secondary instances
/// * `notify` - The NOTIFY targets: the secondary instances' Service ClusterIPs
///
/// # Returns
/// `primaries`: admitted, live primary pod IPs (a secondary's transfer
/// sources); `secondaries`: live secondary pod IPs, gated or not (the
/// primaries' `allow-transfer`); `notify` as given. Every list sorted and
/// de-duplicated.
#[must_use]
pub fn desired_transfer_peers(
    pods: &[Arc<Pod>],
    primary_refs: &[InstanceReference],
    secondary_refs: &[InstanceReference],
    notify: Vec<String>,
) -> ZoneTransferPeers {
    let collect = |refs: &[InstanceReference], require_admitted: bool| {
        let mut ips: Vec<String> = refs
            .iter()
            .flat_map(|r| peer_pod_ips(pods, &r.namespace, &r.name, require_admitted))
            .collect();
        ips.sort();
        ips.dedup();
        ips
    };
    let mut notify = notify;
    notify.sort();
    notify.dedup();
    ZoneTransferPeers {
        primaries: collect(primary_refs, true),
        secondaries: collect(secondary_refs, false),
        notify,
    }
}

/// Which side of a zone must be refreshed (ADR-0019 decision 2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PeerChanges {
    /// The transfer sources moved: every secondary's `primaries` must be
    /// replaced.
    pub primaries_changed: bool,
    /// The secondaries or their NOTIFY targets moved: every primary's
    /// `allow-transfer` / `also-notify` must be rewritten.
    pub secondaries_changed: bool,
}

impl PeerChanges {
    /// Whether any side must be refreshed.
    #[must_use]
    pub fn any(&self) -> bool {
        self.primaries_changed || self.secondaries_changed
    }
}

/// Compare the desired peers with the ones last pushed.
///
/// # Arguments
/// * `recorded` - `status.transferPeers`, absent on a zone never reconciled by
///   an operator that records it
/// * `desired` - The peers the zone should carry now
///
/// # Returns
/// Both sides changed when nothing is recorded; otherwise each side changed
/// exactly when its lists differ.
#[must_use]
pub fn peer_changes(
    recorded: Option<&ZoneTransferPeers>,
    desired: &ZoneTransferPeers,
) -> PeerChanges {
    let Some(recorded) = recorded else {
        return PeerChanges {
            primaries_changed: true,
            secondaries_changed: true,
        };
    };
    PeerChanges {
        primaries_changed: recorded.primaries != desired.primaries,
        secondaries_changed: recorded.secondaries != desired.secondaries
            || recorded.notify != desired.notify,
    }
}

/// The address a primary sends NOTIFY to for the secondaries behind
/// `service`: its ClusterIP, or `None` for a headless Service or one whose
/// ClusterIP is not allocated yet.
#[must_use]
pub fn service_cluster_ip(service: &Service) -> Option<String> {
    service
        .spec
        .as_ref()?
        .cluster_ip
        .as_deref()
        .filter(|ip| !ip.is_empty() && *ip != HEADLESS_CLUSTER_IP)
        .map(str::to_string)
}

/// Whether the pod's bindcar container serves TLS (ADR-0034).
///
/// Read from the container's environment, which cannot change on a running
/// pod, so it states how that bindcar process was started. A pod annotation
/// would not do: annotations can be edited in place, and removing one would
/// make the operator send its token in plaintext.
///
/// # Arguments
/// * `pod` - A BIND9 pod
#[must_use]
pub fn pod_serves_bindcar_tls(pod: &Pod) -> bool {
    pod.spec
        .as_ref()
        .and_then(|spec| {
            spec.containers
                .iter()
                .find(|container| container.name == CONTAINER_NAME_BINDCAR)
        })
        .and_then(|container| container.env.as_ref())
        .is_some_and(|env| env.iter().any(|var| var.name == BINDCAR_TLS_CERT_ENV))
}

/// How each of `instance_name`'s pods serves bindcar: pod IP to `true` for
/// TLS, `false` for plaintext (ADR-0034).
///
/// Covers every pod of the instance that has an IP, admitted or not, running
/// or leaving: the operator writes to pods the zones-loaded gate still holds
/// out of Service, and cleans up on pods that are terminating. When a
/// terminating pod and a live pod report the same IP, the live pod decides.
///
/// # Arguments
/// * `pods` - Every pod in the BIND9 Pod store
/// * `namespace` - The instance's namespace
/// * `instance_name` - The instance's name (the pods' `app.kubernetes.io/instance` label)
#[must_use]
pub fn instance_pod_transports(
    pods: &[Arc<Pod>],
    namespace: &str,
    instance_name: &str,
) -> HashMap<String, bool> {
    let mut transports: HashMap<String, (bool, bool)> = HashMap::new();
    let instance_pods = pods
        .iter()
        .filter(|pod| pod.metadata.namespace.as_deref() == Some(namespace))
        .filter(|pod| {
            pod.metadata
                .labels
                .as_ref()
                .and_then(|labels| labels.get(K8S_INSTANCE))
                .is_some_and(|name| name == instance_name)
        });
    for pod in instance_pods {
        let Some(ip) = pod
            .status
            .as_ref()
            .and_then(|status| status.pod_ip.as_deref())
            .filter(|ip| !ip.is_empty())
        else {
            continue;
        };
        let live = pod.metadata.deletion_timestamp.is_none();
        let tls = pod_serves_bindcar_tls(pod);
        match transports.get(ip) {
            Some((known_live, _)) if *known_live && !live => {}
            _ => {
                transports.insert(ip.to_string(), (live, tls));
            }
        }
    }
    transports
        .into_iter()
        .map(|(ip, (_, tls))| (ip, tls))
        .collect()
}

#[cfg(test)]
#[path = "peers_tests.rs"]
mod peers_tests;
