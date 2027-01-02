// Copyright (c) 2025 Erick Bourgeois, firestoned
// SPDX-License-Identifier: Apache-2.0

//! Unit tests for `context.rs` (the `StoresBind9Ext` helpers).

#[cfg(test)]
mod tests {
    use crate::context::{MultiStore, RecordStores, Stores, StoresBind9Ext};
    use crate::crd::{Bind9Cluster, Bind9Instance, ClusterBind9Provider, DNSZone};
    use k8s_openapi::api::apps::v1::Deployment;
    use k8s_openapi::api::core::v1::{Endpoints, Pod};
    use kube::runtime::{reflector, watcher};

    /// See `bind9::mod_tests`: reqwest is built with `rustls-no-provider`.
    fn ensure_crypto_provider() {
        let _ = bindy_controller_sdk::crypto::provider().install_default();
    }

    fn empty<K>() -> MultiStore<K>
    where
        K: kube::Resource + Clone + 'static,
        K::DynamicType: Default + Eq + std::hash::Hash + Clone + std::fmt::Debug,
    {
        let (store, mut writer) = reflector::store();
        writer.apply_watcher_event(&watcher::Event::Init);
        writer.apply_watcher_event(&watcher::Event::InitDone);
        MultiStore::new(vec![store])
    }

    fn empty_stores() -> Stores {
        Stores {
            cluster_bind9_providers: empty::<ClusterBind9Provider>(),
            bind9_clusters: empty::<Bind9Cluster>(),
            bind9_instances: empty::<Bind9Instance>(),
            bind9_deployments: empty::<Deployment>(),
            endpoints: empty::<Endpoints>(),
            bind9_pods: empty::<Pod>(),
            dnszones: empty::<DNSZone>(),
            records: RecordStores::default(),
        }
    }

    /// Bug B15a: when the Deployment is not in the store yet, the fallback
    /// manager must still carry the instance namespace, or a TLS CA bundle
    /// is read from the wrong namespace.
    #[test]
    fn manager_without_a_deployment_keeps_the_instance_namespace() {
        ensure_crypto_provider();
        let stores = empty_stores();

        let manager = stores.create_bind9_manager_for_instance("inst", "dns");

        assert_eq!(manager.instance_namespace(), Some("dns"));
    }

    /// ADR-0034: a manager built from the stores knows how each of the
    /// instance's pods serves bindcar, so it reaches an unrolled plaintext
    /// pod over http while the spec (here: none) says nothing about TLS.
    #[test]
    fn manager_uses_the_transport_of_each_cached_pod() {
        use crate::constants::CONTAINER_NAME_BINDCAR;
        use crate::labels::K8S_INSTANCE;
        use crate::peers::BINDCAR_TLS_CERT_ENV;
        use k8s_openapi::api::core::v1::{Container, EnvVar, PodSpec, PodStatus};
        use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;

        ensure_crypto_provider();
        let tls_pod = Pod {
            metadata: ObjectMeta {
                name: Some("inst-new".to_string()),
                namespace: Some("dns".to_string()),
                labels: Some([(K8S_INSTANCE.to_string(), "inst".to_string())].into()),
                ..Default::default()
            },
            spec: Some(PodSpec {
                containers: vec![Container {
                    name: CONTAINER_NAME_BINDCAR.to_string(),
                    env: Some(vec![EnvVar {
                        name: BINDCAR_TLS_CERT_ENV.to_string(),
                        value: Some("/etc/bindcar/tls/tls.crt".to_string()),
                        ..Default::default()
                    }]),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            status: Some(PodStatus {
                pod_ip: Some("10.0.0.1".to_string()),
                ..Default::default()
            }),
        };
        let (store, mut writer) = reflector::store();
        writer.apply_watcher_event(&watcher::Event::Init);
        writer.apply_watcher_event(&watcher::Event::InitApply(tls_pod));
        writer.apply_watcher_event(&watcher::Event::InitDone);
        let mut stores = empty_stores();
        stores.bind9_pods = MultiStore::new(vec![store]);

        let manager = stores.create_bind9_manager_for_instance("inst", "dns");

        assert_eq!(
            manager.qualify_server("10.0.0.1:8080"),
            "https://10.0.0.1:8080"
        );
        assert_eq!(
            manager.qualify_server("10.0.0.2:8080"),
            "http://10.0.0.2:8080"
        );
    }
}
