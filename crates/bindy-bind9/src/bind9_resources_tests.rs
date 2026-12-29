// Copyright (c) 2025 Erick Bourgeois, firestoned
// SPDX-License-Identifier: Apache-2.0

//! Unit tests for `bind9_resources`

#[cfg(test)]
mod tests {
    use crate::bind9_resources::{
        build_configmap, build_deployment, build_labels_from_instance, build_pod_disruption_budget,
        build_service, resolve_bindcar_config,
    };
    use crate::constants::{
        BIND9_PRESTOP_DRAIN_SECS, BIND9_TERMINATION_GRACE_PERIOD_SECS, KIND_BIND9_CLUSTER,
    };
    use crate::crd::{
        Bind9Cluster, Bind9Config, Bind9Instance, Bind9InstanceSpec, BindcarConfig, DNSSECConfig,
        RateLimitConfig, ServerRole,
    };
    use crate::labels::{BINDY_CLUSTER_LABEL, BINDY_MANAGED_BY_LABEL, BINDY_ROLE_LABEL};
    use k8s_openapi::api::core::v1::ServiceSpec;
    use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
    use k8s_openapi::apimachinery::pkg::util::intstr::IntOrString;
    use std::collections::BTreeMap;

    /// The `dnssec-policy` statement as hornet writes it, or an empty string
    /// when signing is off.
    fn generate_dnssec_policies(
        global_config: Option<&Bind9Config>,
        instance_config: Option<&Bind9Config>,
    ) -> anyhow::Result<String> {
        let Some(policy) =
            crate::bind9_resources::dnssec_policy_statement(global_config, instance_config)?
        else {
            return Ok(String::new());
        };
        Ok(hornet_bind9::write_named_conf(
            &hornet_bind9::named_conf::NamedConf {
                statements: vec![hornet_bind9::named_conf::Statement::DnssecPolicy(policy)],
            },
            &hornet_bind9::writer::WriteOptions::default(),
        ))
    }

    /// The parsed `options` block of a rendered `named.conf.options`.
    fn options_block(text: &str) -> hornet_bind9::named_conf::OptionsBlock {
        let conf = hornet_bind9::parse_named_conf(text).expect("rendered options parse");
        conf.statements
            .into_iter()
            .find_map(|statement| match statement {
                hornet_bind9::named_conf::Statement::Options(options) => Some(options),
                _ => None,
            })
            .expect("an options block")
    }

    /// `responses-per-second` of the rendered `rate-limit` block, if any.
    fn rrl_responses_per_second(text: &str) -> Option<u32> {
        options_block(text)
            .rate_limit
            .and_then(|rrl| rrl.responses_per_second)
    }

    /// The rendered `forwarders`, as text.
    fn forwarders_of(text: &str) -> Vec<String> {
        options_block(text)
            .forwarders
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    // Built through serde rather than a struct literal: Bind9ClusterCommonSpec
    // has no Default derive, and adding one to production code purely for a test
    // is the wrong trade.
    fn create_test_cluster(name: &str, namespace: &str) -> Bind9Cluster {
        serde_json::from_value(serde_json::json!({
            "apiVersion": "bindy.firestoned.io/v1beta1",
            "kind": "Bind9Cluster",
            "metadata": {
                "name": name,
                "namespace": namespace,
                "uid": "test-cluster-uid",
            },
            "spec": {},
        }))
        .expect("test Bind9Cluster must deserialize")
    }

    fn create_test_instance(name: &str) -> Bind9Instance {
        #[allow(deprecated)]
        Bind9Instance {
            metadata: ObjectMeta {
                name: Some(name.into()),
                namespace: Some("test-ns".into()),
                // Read from the API server, an instance always has a UID;
                // the builders refuse to own anything without one.
                uid: Some("test-instance-uid".into()),
                ..Default::default()
            },
            spec: Bind9InstanceSpec {
                placement: None,
                cluster_ref: "test-cluster".to_string(),
                role: crate::crd::ServerRole::Primary,
                replicas: Some(2),
                version: Some("9.18".into()),
                image: None,
                config_map_refs: None,
                config: Some(Bind9Config {
                    rate_limit: None,
                    recursion: Some(false),
                    allow_query: Some(vec!["0.0.0.0/0".into()]),
                    allow_transfer: Some(vec!["10.0.0.0/8".into()]),
                    dnssec: Some(DNSSECConfig {
                        validation: Some(true),
                        signing: None,
                    }),
                    forwarders: None,
                    listen_on: None,
                    listen_on_v6: None,
                    rndc_secret_ref: None,
                    bindcar_config: None,
                }),
                primary_servers: None,
                volumes: None,
                volume_mounts: None,
                rndc_secret_ref: None,
                rndc_key: None,
                storage: None,
                bindcar_config: None,
            },
            status: None,
        }
    }

    /// Test helper: build labels for a `Bind9Instance`
    fn build_labels(instance_name: &str) -> BTreeMap<String, String> {
        let instance = create_test_instance(instance_name);
        build_labels_from_instance(instance_name, &instance)
    }

    #[test]
    fn test_build_labels() {
        let labels = build_labels("test-instance");
        assert_eq!(labels.get("app").unwrap(), "bind9");
        assert_eq!(labels.get("instance").unwrap(), "test-instance");
        assert_eq!(labels.get("app.kubernetes.io/name").unwrap(), "bind9");
        assert_eq!(
            labels.get("app.kubernetes.io/managed-by").unwrap(),
            "Bind9Instance"
        );
        assert_eq!(labels.get("app.kubernetes.io/part-of").unwrap(), "bindy");
    }

    #[test]
    fn test_build_labels_from_instance_standalone() {
        // Test standalone instance (no managed-by label)
        let instance = create_test_instance("test-instance");
        let labels = build_labels_from_instance("test-instance", &instance);

        assert_eq!(labels.get("app").unwrap(), "bind9");
        assert_eq!(labels.get("instance").unwrap(), "test-instance");
        assert_eq!(labels.get("app.kubernetes.io/name").unwrap(), "bind9");
        assert_eq!(
            labels.get("app.kubernetes.io/managed-by").unwrap(),
            "Bind9Instance"
        );
        assert_eq!(labels.get("app.kubernetes.io/part-of").unwrap(), "bindy");
    }

    #[test]
    fn test_build_labels_from_instance_cluster_managed() {
        // Test instance managed by a cluster
        let mut instance = create_test_instance("test-instance");
        let mut instance_labels = BTreeMap::new();
        instance_labels.insert(
            BINDY_MANAGED_BY_LABEL.to_string(),
            KIND_BIND9_CLUSTER.to_string(),
        );
        instance.metadata.labels = Some(instance_labels);

        let labels = build_labels_from_instance("test-instance", &instance);

        assert_eq!(labels.get("app").unwrap(), "bind9");
        assert_eq!(labels.get("instance").unwrap(), "test-instance");
        assert_eq!(labels.get("app.kubernetes.io/name").unwrap(), "bind9");
        // IMPORTANT: Should propagate Bind9Cluster from instance labels
        assert_eq!(
            labels.get("app.kubernetes.io/managed-by").unwrap(),
            KIND_BIND9_CLUSTER
        );
        assert_eq!(labels.get("app.kubernetes.io/part-of").unwrap(), "bindy");
    }

    #[test]
    fn test_build_deployment_propagates_managed_by_label() {
        // Test that deployment propagates managed-by label from cluster-managed instance
        let mut instance = create_test_instance("test-instance");
        let mut instance_labels = BTreeMap::new();
        instance_labels.insert(
            BINDY_MANAGED_BY_LABEL.to_string(),
            KIND_BIND9_CLUSTER.to_string(),
        );
        instance.metadata.labels = Some(instance_labels);

        let deployment = build_deployment(
            "test-instance",
            "test-ns",
            &instance,
            None,
            None,
            "test-instance-rndc-key",
        )
        .expect("build_deployment");

        let labels = deployment.metadata.labels.as_ref().unwrap();
        assert_eq!(
            labels.get("app.kubernetes.io/managed-by").unwrap(),
            KIND_BIND9_CLUSTER,
            "Deployment should propagate managed-by label from instance"
        );
    }

    #[test]
    fn test_build_deployment_propagates_role_label() {
        use crate::labels::{BINDY_ROLE_LABEL, ROLE_PRIMARY};

        // Test that deployment propagates role label from instance
        let mut instance = create_test_instance("test-primary");
        let mut instance_labels = BTreeMap::new();
        instance_labels.insert(BINDY_ROLE_LABEL.to_string(), ROLE_PRIMARY.to_string());
        instance.metadata.labels = Some(instance_labels);

        let deployment = build_deployment(
            "test-primary",
            "test-ns",
            &instance,
            None,
            None,
            "test-primary-rndc-key",
        )
        .expect("build_deployment");

        // Check deployment metadata labels
        let deployment_labels = deployment.metadata.labels.as_ref().unwrap();
        assert_eq!(
            deployment_labels.get(BINDY_ROLE_LABEL).unwrap(),
            ROLE_PRIMARY,
            "Deployment metadata should propagate role label from instance"
        );

        // Check pod template labels (important for pod selectors)
        let pod_labels = deployment
            .spec
            .as_ref()
            .unwrap()
            .template
            .metadata
            .as_ref()
            .unwrap()
            .labels
            .as_ref()
            .unwrap();
        assert_eq!(
            pod_labels.get(BINDY_ROLE_LABEL).unwrap(),
            ROLE_PRIMARY,
            "Pod template should propagate role label from instance"
        );

        // Verify selector includes role label
        let selector_labels = deployment
            .spec
            .as_ref()
            .unwrap()
            .selector
            .match_labels
            .as_ref()
            .unwrap();
        assert_eq!(
            selector_labels.get(BINDY_ROLE_LABEL).unwrap(),
            ROLE_PRIMARY,
            "Deployment selector should include role label"
        );
    }

    #[test]
    fn test_build_deployment_without_role_label() {
        use crate::labels::BINDY_ROLE_LABEL;

        // Test that deployment works fine when instance has no role label
        let instance = create_test_instance("test-instance");
        // Don't add role label

        let deployment = build_deployment(
            "test-instance",
            "test-ns",
            &instance,
            None,
            None,
            "test-instance-rndc-key",
        )
        .expect("build_deployment");

        let labels = deployment.metadata.labels.as_ref().unwrap();
        assert!(
            !labels.contains_key(BINDY_ROLE_LABEL),
            "Deployment should not have role label when instance doesn't have one"
        );
    }

    #[test]
    fn test_build_service_propagates_managed_by_label() {
        // Test that service propagates managed-by label from cluster-managed instance
        let mut instance = create_test_instance("test-instance");
        let mut instance_labels = BTreeMap::new();
        instance_labels.insert(
            BINDY_MANAGED_BY_LABEL.to_string(),
            KIND_BIND9_CLUSTER.to_string(),
        );
        instance.metadata.labels = Some(instance_labels);

        let service = build_service(
            "test-instance",
            "test-ns",
            &instance,
            instance.spec.bindcar_config.as_ref(),
            None,
        )
        .expect("build_service");

        let labels = service.metadata.labels.as_ref().unwrap();
        assert_eq!(
            labels.get("app.kubernetes.io/managed-by").unwrap(),
            KIND_BIND9_CLUSTER,
            "Service should propagate managed-by label from instance"
        );
    }

    #[test]
    fn test_build_configmap() {
        let instance = create_test_instance("test");
        let cm = build_configmap("test", "test-ns", &instance, None, None).unwrap();

        assert_eq!(cm.metadata.name.as_deref(), Some("test-config"));
        assert_eq!(cm.metadata.namespace.as_deref(), Some("test-ns"));

        let data = cm.data.unwrap();
        assert!(data.contains_key("named.conf"));
        assert!(data.contains_key("named.conf.options"));

        let options = data.get("named.conf.options").unwrap();
        assert!(options.contains("recursion no"));
        assert!(options.contains("allow-query { 0.0.0.0/0; }"));
        assert!(options.contains("allow-transfer { 10.0.0.0/8; }"));
        assert!(options.contains("dnssec-validation auto"));
    }

    #[test]
    fn test_build_deployment() {
        let instance = create_test_instance("test");
        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");

        assert_eq!(deployment.metadata.name.as_deref(), Some("test"));
        assert_eq!(deployment.metadata.namespace.as_deref(), Some("test-ns"));

        let spec = deployment.spec.unwrap();
        assert_eq!(spec.replicas, Some(2));

        let pod_spec = spec.template.spec.unwrap();
        // Should have 2 containers: bind9 + api sidecar
        assert_eq!(pod_spec.containers.len(), 2);

        let container = &pod_spec.containers[0];
        assert_eq!(container.name, "bind9");
        assert_eq!(
            container.image.as_deref(),
            Some("internetsystemsconsortium/bind9:9.18")
        );

        let ports = container.ports.as_ref().unwrap();
        // Should have 3 ports: DNS TCP, DNS UDP, and RNDC
        assert_eq!(ports.len(), 3);
        assert_eq!(ports[0].container_port, 5353); // DNS TCP (unprivileged)
        assert_eq!(ports[1].container_port, 5353); // DNS UDP (unprivileged)
        assert_eq!(ports[2].container_port, 9530); // RNDC (non-privileged)
    }

    #[test]
    fn test_build_service() {
        let instance = create_test_instance("test");
        let service = build_service(
            "test",
            "test-ns",
            &instance,
            instance.spec.bindcar_config.as_ref(),
            None,
        )
        .expect("build_service");

        assert_eq!(service.metadata.name.as_deref(), Some("test"));
        assert_eq!(service.metadata.namespace.as_deref(), Some("test-ns"));

        let spec = service.spec.unwrap();
        assert_eq!(spec.type_.as_deref(), Some("ClusterIP"));

        let ports = spec.ports.unwrap();
        assert_eq!(ports.len(), 3);
        assert_eq!(ports[0].port, 53); // dns-tcp
        assert_eq!(ports[1].port, 53); // dns-udp
        assert_eq!(ports[2].port, 80); // http api
    }

    /// A deleted Pod is removed from the Service endpoints in parallel with its
    /// SIGTERM, so without a preStop delay `named` can die while kube-proxy is
    /// still forwarding queries to it. The hook holds the container open long
    /// enough for that removal to propagate.
    #[test]
    fn test_bind9_container_has_prestop_drain_hook() {
        let instance = create_test_instance("test");
        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();
        let container = &pod_spec.containers[0];
        assert_eq!(container.name, "bind9");

        let lifecycle = container
            .lifecycle
            .as_ref()
            .expect("bind9 container must define a lifecycle");
        let pre_stop = lifecycle
            .pre_stop
            .as_ref()
            .expect("bind9 container must define a preStop hook");
        let command = pre_stop
            .exec
            .as_ref()
            .expect("preStop must be an exec hook")
            .command
            .as_ref()
            .expect("preStop exec must define a command");

        let joined = command.join(" ");
        assert!(
            joined.contains(&BIND9_PRESTOP_DRAIN_SECS.to_string()),
            "preStop must wait BIND9_PRESTOP_DRAIN_SECS for endpoint removal, got: {joined}"
        );
        assert!(
            joined.contains("rndc") && joined.contains("sync"),
            "preStop must flush journals to disk so a Pod backed by a PVC does not \
             lose dynamic updates, got: {joined}"
        );
    }

    /// The grace period has to outlast the preStop drain, or the kubelet SIGKILLs
    /// the container mid-hook and the drain never happens.
    #[test]
    fn test_pod_spec_termination_grace_period_outlasts_prestop() {
        let instance = create_test_instance("test");
        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();

        let grace = pod_spec
            .termination_grace_period_seconds
            .expect("pod spec must set terminationGracePeriodSeconds explicitly");
        assert_eq!(grace, BIND9_TERMINATION_GRACE_PERIOD_SECS);
        assert!(
            grace > i64::from(BIND9_PRESTOP_DRAIN_SECS),
            "grace period {grace}s must exceed the {BIND9_PRESTOP_DRAIN_SECS}s preStop drain"
        );
    }

    /// Every BIND9 pod is held out of its Service until the operator reports
    /// its zones loaded (ADR-0017): the pod template lists exactly the
    /// zones-loaded readiness gate.
    #[test]
    fn test_pod_spec_has_zones_loaded_readiness_gate() {
        let instance = create_test_instance("test");
        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();

        let gates: Vec<String> = pod_spec
            .readiness_gates
            .expect("pod spec must declare readinessGates")
            .into_iter()
            .map(|gate| gate.condition_type)
            .collect();
        assert_eq!(
            gates,
            vec![crate::constants::ZONES_LOADED_CONDITION_TYPE.to_string()]
        );
    }

    /// The gate is part of every role's pod template, secondaries included:
    /// a secondary that has not been given its zones answers REFUSED too.
    #[test]
    fn test_secondary_pod_spec_has_zones_loaded_readiness_gate() {
        let mut instance = create_test_instance("test-secondary");
        instance.spec.role = ServerRole::Secondary;
        let deployment = build_deployment(
            "test-secondary",
            "test-ns",
            &instance,
            None,
            None,
            "test-rndc-key",
        )
        .expect("build_deployment");
        let gates = deployment
            .spec
            .unwrap()
            .template
            .spec
            .unwrap()
            .readiness_gates
            .unwrap_or_default();
        assert!(gates
            .iter()
            .any(|gate| gate.condition_type == crate::constants::ZONES_LOADED_CONDITION_TYPE));
    }

    /// Without a PodDisruptionBudget a node drain or cluster upgrade can evict
    /// every primary of a cluster at once, which is the case that produced a
    /// ~115s window where the Pods were Ready but served no zones.
    #[test]
    fn test_pdb_allows_only_one_primary_down_at_a_time() {
        let pdb = build_pod_disruption_budget("prod-dns", "dns-ns", ServerRole::Primary, None)
            .expect("build_pod_disruption_budget");

        assert_eq!(pdb.metadata.name.as_deref(), Some("prod-dns-primary-pdb"));
        assert_eq!(pdb.metadata.namespace.as_deref(), Some("dns-ns"));

        let spec = pdb.spec.expect("PDB must have a spec");
        // maxUnavailable, not minAvailable: with a single primary minAvailable
        // would block every eviction and hang `kubectl drain` forever.
        assert!(
            spec.min_available.is_none(),
            "minAvailable would deadlock drains on a single-primary cluster"
        );
        assert_eq!(spec.max_unavailable, Some(IntOrString::Int(1)));

        // The selector must match the labels the operand Pods actually carry.
        let labels = spec
            .selector
            .expect("PDB must select Pods")
            .match_labels
            .expect("PDB selector must use matchLabels");
        assert_eq!(labels.get("app").map(String::as_str), Some("bind9"));
        assert_eq!(
            labels.get(BINDY_CLUSTER_LABEL).map(String::as_str),
            Some("prod-dns")
        );
        assert_eq!(
            labels.get(BINDY_ROLE_LABEL).map(String::as_str),
            Some("primary")
        );
    }

    /// Secondaries get their own budget so draining a secondary can never count
    /// against the primaries' allowance.
    #[test]
    fn test_pdb_is_built_per_role() {
        let secondary =
            build_pod_disruption_budget("prod-dns", "dns-ns", ServerRole::Secondary, None)
                .expect("build_pod_disruption_budget");
        assert_eq!(
            secondary.metadata.name.as_deref(),
            Some("prod-dns-secondary-pdb")
        );
        let labels = secondary
            .spec
            .unwrap()
            .selector
            .unwrap()
            .match_labels
            .unwrap();
        assert_eq!(
            labels.get(BINDY_ROLE_LABEL).map(String::as_str),
            Some("secondary")
        );
    }

    /// The PDB is owned by its Bind9Cluster, so deleting the cluster garbage
    /// collects it instead of leaving a budget that blocks future drains.
    #[test]
    fn test_pdb_has_owner_reference_to_cluster() {
        let cluster = create_test_cluster("prod-dns", "dns-ns");
        let pdb =
            build_pod_disruption_budget("prod-dns", "dns-ns", ServerRole::Primary, Some(&cluster))
                .expect("build_pod_disruption_budget");

        let owners = pdb
            .metadata
            .owner_references
            .expect("PDB must be owned by its Bind9Cluster");
        assert_eq!(owners.len(), 1);
        assert_eq!(owners[0].kind, KIND_BIND9_CLUSTER);
        assert_eq!(owners[0].name, "prod-dns");
        assert_eq!(owners[0].controller, Some(true));
    }

    // BindcarConfig has no Default derive, so tests build it from JSON rather
    // than force a derive onto a production CRD type.
    fn bindcar(spec: serde_json::Value) -> BindcarConfig {
        serde_json::from_value(spec).expect("test BindcarConfig must deserialize")
    }

    fn cluster_with_bindcar(spec: serde_json::Value) -> Bind9Cluster {
        let mut cluster = create_test_cluster("prod-dns", "dns-ns");
        cluster.spec.common.global = Some(
            serde_json::from_value(serde_json::json!({ "bindcarConfig": spec }))
                .expect("test Bind9Config must deserialize"),
        );
        cluster
    }

    /// An instance that says nothing about the sidecar inherits the cluster's
    /// configuration wholesale.
    #[test]
    fn test_bindcar_config_inherited_when_instance_is_silent() {
        let cluster = cluster_with_bindcar(serde_json::json!({
            "image": "ghcr.io/firestoned/bindcar:v0.7.4",
            "envVars": [{"name": "RATE_LIMIT_REQUESTS", "value": "600"}],
        }));
        let mut instance = create_test_instance("inherits");
        instance.spec.bindcar_config = None;

        let resolved = resolve_bindcar_config(&instance, Some(&cluster), None)
            .expect("cluster config must be inherited");
        assert_eq!(
            resolved.image.as_deref(),
            Some("ghcr.io/firestoned/bindcar:v0.7.4")
        );
        assert_eq!(resolved.env_vars.as_ref().map(Vec::len), Some(1));
    }

    /// Setting one unrelated instance-level field must not discard everything the
    /// cluster configured. Before the merge fix this dropped the cluster's pinned
    /// image and every environment variable with it.
    #[test]
    fn test_instance_field_does_not_discard_cluster_config() {
        let cluster = cluster_with_bindcar(serde_json::json!({
            "image": "ghcr.io/firestoned/bindcar:v0.7.4",
            "port": 8080,
            "envVars": [{"name": "RATE_LIMIT_REQUESTS", "value": "600"}],
        }));
        let mut instance = create_test_instance("partial");
        instance.spec.bindcar_config = Some(bindcar(serde_json::json!({
            "logLevel": "debug",
        })));

        let resolved = resolve_bindcar_config(&instance, Some(&cluster), None).unwrap();
        assert_eq!(resolved.log_level.as_deref(), Some("debug"));
        assert_eq!(
            resolved.image.as_deref(),
            Some("ghcr.io/firestoned/bindcar:v0.7.4"),
            "instance logLevel must not drop the cluster's pinned image"
        );
        assert_eq!(resolved.port, Some(8080));
        assert_eq!(
            resolved.env_vars.as_ref().map(Vec::len),
            Some(1),
            "instance logLevel must not drop the cluster's env vars"
        );
    }

    /// Environment variables merge by name so an instance can override or add a
    /// single variable without restating the cluster's whole list.
    #[test]
    fn test_env_vars_merge_by_name_with_instance_winning() {
        let cluster = cluster_with_bindcar(serde_json::json!({
            "envVars": [
                {"name": "SHARED", "value": "cluster"},
                {"name": "ONLY_CLUSTER", "value": "1"},
            ],
        }));
        let mut instance = create_test_instance("merging");
        instance.spec.bindcar_config = Some(bindcar(serde_json::json!({
            "envVars": [
                {"name": "SHARED", "value": "instance"},
                {"name": "ONLY_INSTANCE", "value": "2"},
            ],
        })));

        let resolved = resolve_bindcar_config(&instance, Some(&cluster), None).unwrap();
        let vars = resolved.env_vars.expect("merged env vars");
        let get = |n: &str| {
            vars.iter()
                .find(|v| v.name == n)
                .and_then(|v| v.value.clone())
        };

        assert_eq!(get("SHARED").as_deref(), Some("instance"));
        assert_eq!(get("ONLY_CLUSTER").as_deref(), Some("1"));
        assert_eq!(get("ONLY_INSTANCE").as_deref(), Some("2"));
        assert_eq!(vars.len(), 3, "a name must not appear twice: {vars:?}");
    }

    /// With nothing configured anywhere the sidecar keeps its built-in defaults.
    #[test]
    fn test_bindcar_config_absent_everywhere_is_none() {
        let mut instance = create_test_instance("bare");
        instance.spec.bindcar_config = None;
        assert!(resolve_bindcar_config(&instance, None, None).is_none());
    }

    /// End-to-end through build_deployment: the merged configuration has to reach
    /// the sidecar container, not just the resolver. This is the shape that bit
    /// the integration suite — an instance pinning only `logLevel` ran with the
    /// default image and none of the cluster's env vars.
    #[test]
    fn test_merged_bindcar_config_reaches_the_sidecar_container() {
        let cluster = cluster_with_bindcar(serde_json::json!({
            "image": "ghcr.io/firestoned/bindcar:v0.7.4",
            "envVars": [{"name": "RATE_LIMIT_REQUESTS", "value": "600"}],
        }));
        let mut instance = create_test_instance("e2e");
        instance.spec.cluster_ref = "prod-dns".to_string();
        instance.spec.bindcar_config = Some(bindcar(serde_json::json!({
            "logLevel": "debug",
        })));

        let deployment = build_deployment(
            "e2e",
            "dns-ns",
            &instance,
            Some(&cluster),
            None,
            "test-rndc-key",
        )
        .expect("build_deployment");
        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();
        let sidecar = pod_spec
            .containers
            .iter()
            .find(|c| c.name == "api")
            .expect("sidecar container must exist");

        assert_eq!(
            sidecar.image.as_deref(),
            Some("ghcr.io/firestoned/bindcar:v0.7.4"),
            "cluster's pinned image must survive an instance-level logLevel"
        );
        let names: Vec<&str> = sidecar
            .env
            .as_ref()
            .expect("sidecar env")
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert!(
            names.contains(&"RATE_LIMIT_REQUESTS"),
            "cluster env vars must survive an instance-level logLevel, got: {names:?}"
        );
    }

    /// The sidecar had no probes at all, so a wedged bindcar still counted as
    /// Ready and the operator would push zones into it. /api/v1/ready checks the
    /// zone directory and that rndc answers, which means `named` is alive.
    #[test]
    fn test_sidecar_has_readiness_probe_on_ready_endpoint() {
        let instance = create_test_instance("probe");
        let deployment =
            build_deployment("probe", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();
        let sidecar = pod_spec
            .containers
            .iter()
            .find(|c| c.name == "api")
            .expect("sidecar container");

        let http = sidecar
            .readiness_probe
            .as_ref()
            .expect("sidecar must have a readiness probe")
            .http_get
            .as_ref()
            .expect("readiness probe must be an httpGet");

        assert_eq!(http.path.as_deref(), Some("/api/v1/ready"));
        // Plaintext sidecar: the probe must not ask for TLS.
        assert!(
            http.scheme.as_deref() != Some("HTTPS"),
            "probe must use HTTP when the sidecar is not serving TLS"
        );
    }

    /// With TLS on, the sidecar serves HTTPS *only* — an HTTP probe would be
    /// refused and the Pod would never become Ready, which is exactly the
    /// failure the TLS e2e exists to catch.
    #[test]
    fn test_sidecar_readiness_probe_uses_https_when_tls_enabled() {
        let mut instance = create_test_instance("probe-tls");
        instance.spec.bindcar_config = Some(bindcar(serde_json::json!({
            "tls": {
                "enabled": true,
                "secretName": "bindcar-tls",
                "caBundle": {"secretRef": {"name": "bindy-ca", "key": "ca.crt"}},
            },
        })));

        let deployment = build_deployment(
            "probe-tls",
            "test-ns",
            &instance,
            None,
            None,
            "test-rndc-key",
        )
        .expect("build_deployment");
        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();
        let sidecar = pod_spec
            .containers
            .iter()
            .find(|c| c.name == "api")
            .expect("sidecar container");

        let http = sidecar
            .readiness_probe
            .as_ref()
            .expect("sidecar must have a readiness probe")
            .http_get
            .as_ref()
            .expect("readiness probe must be an httpGet");

        assert_eq!(http.scheme.as_deref(), Some("HTTPS"));
        assert_eq!(http.path.as_deref(), Some("/api/v1/ready"));
    }

    #[test]
    fn test_build_pod_spec() {
        let instance = create_test_instance("test");
        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();

        // Verify volumes
        let volumes = pod_spec.volumes.unwrap();
        assert_eq!(volumes.len(), 5);
        // Order: zones, cache, rndc-key, tmp, config (from build_volumes function).
        // `tmp` is the memory-backed writable scratch dir for the bindcar
        // sidecar (TMPDIR), required under PSA `restricted`.
        assert_eq!(volumes[0].name, "zones");
        assert_eq!(volumes[1].name, "cache");
        assert_eq!(volumes[2].name, "rndc-key");
        assert_eq!(volumes[3].name, "tmp");
        assert_eq!(volumes[4].name, "config");
        // The tmp volume must be a memory-backed emptyDir.
        let tmp_vol = &volumes[3];
        assert_eq!(
            tmp_vol.empty_dir.as_ref().unwrap().medium.as_deref(),
            Some("Memory")
        );

        // Verify container configuration
        let container = &pod_spec.containers[0];
        assert_eq!(container.name, "bind9");

        // Verify volume mounts
        let mounts = container.volume_mounts.as_ref().unwrap();
        assert_eq!(mounts.len(), 6); // zones, cache, rndc-key, named.conf, named.conf.options, rndc.conf
        assert!(mounts.iter().any(|m| m.name == "config"));
        assert!(mounts.iter().any(|m| m.name == "zones"));
        assert!(mounts.iter().any(|m| m.name == "cache"));
        assert!(mounts.iter().any(|m| m.name == "rndc-key"));

        // Verify probes
        assert!(container.liveness_probe.is_some());
        assert!(container.readiness_probe.is_some());
    }

    #[test]
    fn test_build_deployment_replicas() {
        let mut instance = create_test_instance("test");
        instance.spec.replicas = Some(5);

        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let spec = deployment.spec.unwrap();

        assert_eq!(spec.replicas, Some(5));
    }

    #[test]
    fn test_build_deployment_version() {
        let mut instance = create_test_instance("test");
        instance.spec.version = Some("9.20".into());

        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();
        let container = &pod_spec.containers[0];

        assert_eq!(
            container.image.as_deref(),
            Some("internetsystemsconsortium/bind9:9.20")
        );
    }

    #[test]
    fn test_build_service_ports() {
        let instance = create_test_instance("test");

        let service = build_service(
            "test",
            "test-ns",
            &instance,
            instance.spec.bindcar_config.as_ref(),
            None,
        )
        .expect("build_service");
        let spec = service.spec.unwrap();
        let ports = spec.ports.unwrap();

        // Service should expose DNS (TCP/UDP) and HTTP API (not RNDC)
        assert_eq!(ports.len(), 3);

        // Check DNS TCP port
        let tcp_port = ports
            .iter()
            .find(|p| p.name.as_deref() == Some("dns-tcp"))
            .unwrap();
        assert_eq!(tcp_port.port, 53);
        assert_eq!(tcp_port.protocol.as_deref(), Some("TCP"));

        // Check DNS UDP port
        let udp_port = ports
            .iter()
            .find(|p| p.name.as_deref() == Some("dns-udp"))
            .unwrap();
        assert_eq!(udp_port.port, 53);
        assert_eq!(udp_port.protocol.as_deref(), Some("UDP"));

        // Check HTTP API port (not RNDC)
        let http_port = ports
            .iter()
            .find(|p| p.name.as_deref() == Some("http"))
            .unwrap();
        assert_eq!(http_port.port, 80, "HTTP API should be exposed on port 80");
        assert_eq!(http_port.protocol.as_deref(), Some("TCP"));

        // Verify RNDC port is NOT exposed
        assert!(
            ports.iter().all(|p| p.name.as_deref() != Some("rndc")),
            "RNDC port should not be exposed in Service (localhost only)"
        );
    }

    #[test]
    fn test_configmap_contains_all_files() {
        let instance = create_test_instance("test");
        let cm = build_configmap("test", "test-ns", &instance, None, None).unwrap();

        let data = cm.data.unwrap();
        assert!(data.contains_key("named.conf"));
        assert!(data.contains_key("named.conf.options"));
    }

    #[test]
    fn test_labels_consistency() {
        let labels = build_labels("my-instance");

        // Verify all required labels are present
        assert!(labels.contains_key("app"));
        assert!(labels.contains_key("instance"));
        assert!(labels.contains_key("app.kubernetes.io/name"));
        assert!(labels.contains_key("app.kubernetes.io/instance"));
        assert!(labels.contains_key("app.kubernetes.io/component"));
        assert!(labels.contains_key("app.kubernetes.io/managed-by"));

        // Verify label values
        assert_eq!(labels.get("instance").unwrap(), "my-instance");
    }

    #[test]
    fn test_configmap_naming() {
        let instance = create_test_instance("test-instance");
        let cm = build_configmap("test-instance", "test-ns", &instance, None, None).unwrap();

        assert_eq!(cm.metadata.name.as_deref(), Some("test-instance-config"));
        assert_eq!(cm.metadata.namespace.as_deref(), Some("test-ns"));
    }

    #[test]
    fn test_deployment_selector_matches_labels() {
        let instance = create_test_instance("test");
        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");

        let spec = deployment.spec.unwrap();
        let selector_labels = spec.selector.match_labels.unwrap();
        let pod_labels = spec.template.metadata.unwrap().labels.unwrap();

        // Verify selector matches pod labels
        for (key, value) in &selector_labels {
            assert_eq!(pod_labels.get(key), Some(value));
        }
    }

    #[test]
    fn test_service_selector_matches_deployment() {
        let instance = create_test_instance("test");

        let service = build_service(
            "test",
            "test-ns",
            &instance,
            instance.spec.bindcar_config.as_ref(),
            None,
        )
        .expect("build_service");
        let deployment_labels = build_labels("test");

        let svc_selector = service.spec.unwrap().selector.unwrap();

        // Verify service selector matches deployment labels
        for (key, value) in &svc_selector {
            assert_eq!(deployment_labels.get(key), Some(value));
        }
    }

    // =====================================================
    // Comprehensive Edge-Case Tests for Missing Coverage
    // =====================================================

    // =====================================================
    // bug-044: custom configMapRefs must never break the
    // generated ConfigMap / `config` volume / mounts triad
    // =====================================================

    /// Build a standalone instance (no clusterRef) with the given
    /// `configMapRefs`, so the generated `ConfigMap` name (`{name}-config`)
    /// matches what the `config` volume must reference.
    fn standalone_instance_with_refs(
        name: &str,
        named_conf: Option<&str>,
        named_conf_options: Option<&str>,
    ) -> Bind9Instance {
        use crate::crd::ConfigMapRefs;

        let mut instance = create_test_instance(name);
        instance.spec.cluster_ref = String::new();
        instance.spec.config_map_refs = Some(ConfigMapRefs {
            named_conf_zones: None,
            named_conf: named_conf.map(ToString::to_string),
            named_conf_options: named_conf_options.map(ToString::to_string),
        });
        instance
    }

    /// Assert the ConfigMap / volume / mount contract for an instance:
    /// - the generated `ConfigMap` always exists and always carries
    ///   `rndc.conf`, plus exactly the files NOT overridden by refs
    /// - the `config` volume always exists and points at the generated
    ///   `ConfigMap`
    /// - every volumeMount in every container has a matching volume
    fn assert_configmap_volume_mount_consistency(
        instance: &Bind9Instance,
        name: &str,
        expect_named_conf_generated: bool,
        expect_options_generated: bool,
    ) {
        // Generated ConfigMap must always exist with the expected files.
        let cm = build_configmap(name, "test-ns", instance, None, None)
            .expect("build_configmap must succeed");
        let data = cm.data.expect("generated ConfigMap must have data");
        assert!(
            data.contains_key("rndc.conf"),
            "generated ConfigMap must always contain rndc.conf"
        );
        assert_eq!(
            data.contains_key("named.conf"),
            expect_named_conf_generated,
            "named.conf presence mismatch in generated ConfigMap"
        );
        assert_eq!(
            data.contains_key("named.conf.options"),
            expect_options_generated,
            "named.conf.options presence mismatch in generated ConfigMap"
        );

        let deployment = build_deployment(
            name,
            "test-ns",
            instance,
            None,
            None,
            &format!("{name}-rndc-key"),
        )
        .expect("build_deployment");
        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();
        let volumes = pod_spec.volumes.as_ref().expect("pod must have volumes");

        // The `config` volume must always exist and reference the generated
        // ConfigMap (it always carries at least rndc.conf).
        let config_volume = volumes
            .iter()
            .find(|v| v.name == "config")
            .expect("`config` volume must always be present");
        assert_eq!(
            config_volume
                .config_map
                .as_ref()
                .expect("`config` volume must be ConfigMap-backed")
                .name,
            format!("{name}-config"),
            "`config` volume must reference the generated ConfigMap"
        );

        // Every mount in every container must reference an existing volume,
        // otherwise the API server rejects the Deployment (422).
        for container in &pod_spec.containers {
            for mount in container.volume_mounts.as_ref().unwrap() {
                assert!(
                    volumes.iter().any(|v| v.name == mount.name),
                    "container {} mounts volume {:?} which does not exist in pod volumes",
                    container.name,
                    mount.name
                );
            }
        }
    }

    #[test]
    fn test_configmap_volume_consistency_no_refs() {
        let mut instance = create_test_instance("test");
        instance.spec.cluster_ref = String::new();
        assert_configmap_volume_mount_consistency(&instance, "test", true, true);
    }

    #[test]
    fn test_configmap_volume_consistency_only_named_conf_ref() {
        let instance = standalone_instance_with_refs("test", Some("custom-named-conf"), None);
        assert_configmap_volume_mount_consistency(&instance, "test", false, true);
    }

    #[test]
    fn test_configmap_volume_consistency_only_options_ref() {
        let instance = standalone_instance_with_refs("test", None, Some("custom-options"));
        assert_configmap_volume_mount_consistency(&instance, "test", true, false);
    }

    #[test]
    fn test_configmap_volume_consistency_both_refs() {
        let instance = standalone_instance_with_refs(
            "test",
            Some("custom-named-conf"),
            Some("custom-options"),
        );
        assert_configmap_volume_mount_consistency(&instance, "test", false, false);
    }

    #[test]
    fn test_configmap_with_empty_custom_refs_generates_config() {
        use crate::crd::ConfigMapRefs;

        let mut instance = create_test_instance("test");
        instance.spec.config_map_refs = Some(ConfigMapRefs {
            named_conf_zones: None,
            named_conf: None,
            named_conf_options: None,
        });

        let cm = build_configmap("test", "test-ns", &instance, None, None).unwrap();

        // Should still generate a full ConfigMap if refs exist but are empty
        let data = cm.data.unwrap();
        assert!(data.contains_key("named.conf"));
        assert!(data.contains_key("named.conf.options"));
        assert!(data.contains_key("rndc.conf"));
    }

    #[test]
    fn build_configmap_rejects_acl_injection_payload() {
        // H1 regression: a CRD that closes the ACL block and injects a new
        // `zone` directive must cause reconciliation to fail rather than
        // silently producing booby-trapped named.conf contents.
        let mut instance = create_test_instance("injection-test");
        let config = instance.spec.config.as_mut().unwrap();
        config.allow_query = Some(vec![
            "any; }; zone \"evil.example\" { type master; file \"/etc/passwd\"; }; acl x { any"
                .to_string(),
        ]);

        let result = build_configmap("injection-test", "test-ns", &instance, None, None);

        assert!(result.is_err(), "malicious ACL entry was not rejected");
        let err = format!("{:#}", result.unwrap_err());
        assert!(
            err.contains("allow_query"),
            "error message should point at allow_query: {err}"
        );
    }

    #[test]
    fn test_configmap_with_empty_allow_query_list() {
        let mut instance = create_test_instance("test");
        instance.spec.config.as_mut().unwrap().allow_query = Some(vec![]);

        let cm = build_configmap("test", "test-ns", &instance, None, None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        // Empty allow_query list should result in no allow-query directive
        assert!(!options.contains("allow-query"));
    }

    #[test]
    fn test_configmap_with_empty_allow_transfer_list() {
        let mut instance = create_test_instance("test");
        instance.spec.config.as_mut().unwrap().allow_transfer = Some(vec![]);

        let cm = build_configmap("test", "test-ns", &instance, None, None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        // Empty allow_transfer list should result in "none"
        assert!(options.contains("allow-transfer { none; }"));
    }

    #[test]
    fn test_configmap_with_no_config_section() {
        let mut instance = create_test_instance("test");
        instance.spec.config = None;

        let cm = build_configmap("test", "test-ns", &instance, None, None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        // Defaults should be applied - recursion no.
        assert!(options.contains("recursion no"));
        // With no config, allow-transfer must be explicitly denied rather than
        // omitted: an omitted directive falls back to BIND9's default of
        // `allow-transfer { any; }`, which would expose the zone to AXFR from
        // anyone. Deny by default instead.
        assert!(options.contains("allow-transfer { none; }"));
    }

    #[test]
    fn test_configmap_with_config_but_no_transfer_acl_denies_by_default() {
        // A config section exists (recursion/dnssec set) but no allow_transfer
        // ACL and no cluster — the options-level default must still be `none`,
        // not an omitted directive (which would inherit BIND9's `any` default).
        let mut instance = create_test_instance("test");
        instance.spec.config.as_mut().unwrap().allow_transfer = None;

        let cm = build_configmap("test", "test-ns", &instance, None, None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert!(options.contains("allow-transfer { none; }"));
    }

    #[test]
    fn test_configmap_rate_limit_on_by_default() {
        // RRL is on by default: no rateLimit configured → conservative default.
        let instance = create_test_instance("test");
        let cm = build_configmap("test", "test-ns", &instance, None, None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert_eq!(rrl_responses_per_second(&options), Some(15));
    }

    #[test]
    fn test_configmap_rate_limit_custom_value() {
        let mut instance = create_test_instance("test");
        instance.spec.config.as_mut().unwrap().rate_limit = Some(RateLimitConfig {
            responses_per_second: Some(50),
        });

        let cm = build_configmap("test", "test-ns", &instance, None, None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert_eq!(rrl_responses_per_second(&options), Some(50));
        assert!(!options.contains("responses-per-second 15"));
    }

    #[test]
    fn test_configmap_rate_limit_disabled_with_zero() {
        // responsesPerSecond: 0 disables RRL — no directive emitted.
        let mut instance = create_test_instance("test");
        instance.spec.config.as_mut().unwrap().rate_limit = Some(RateLimitConfig {
            responses_per_second: Some(0),
        });

        let cm = build_configmap("test", "test-ns", &instance, None, None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert!(!options.contains("rate-limit"));
    }

    #[test]
    fn test_configmap_rate_limit_default_when_no_config_section() {
        // Even a config-less instance gets the default RRL (on by default).
        let mut instance = create_test_instance("test");
        instance.spec.config = None;

        let cm = build_configmap("test", "test-ns", &instance, None, None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert_eq!(rrl_responses_per_second(&options), Some(15));
    }

    #[test]
    fn test_configmap_with_dnssec_validation_disabled() {
        let mut instance = create_test_instance("test");
        instance.spec.config.as_mut().unwrap().dnssec = Some(DNSSECConfig {
            validation: Some(false),
            signing: None,
        });

        let cm = build_configmap("test", "test-ns", &instance, None, None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        // Should contain dnssec-validation no when disabled
        assert!(options.contains("dnssec-validation no"));
        assert!(!options.contains("dnssec-validation auto"));
    }

    #[test]
    fn test_configmap_with_dnssec_validation_enabled() {
        let mut instance = create_test_instance("test");
        instance.spec.config.as_mut().unwrap().dnssec = Some(DNSSECConfig {
            validation: Some(true),
            signing: None,
        });

        let cm = build_configmap("test", "test-ns", &instance, None, None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        // DNSSEC is always enabled in BIND 9.15+, only validation can be
        // configured. `auto` validates with BIND's built-in root trust anchor;
        // `yes` would need `trust-anchors`, which bindy does not configure, so
        // 9.18 validated nothing and 9.20 refuses to load.
        assert!(options.contains("dnssec-validation auto"));
        assert!(!options.contains("dnssec-validation yes"));
    }

    #[test]
    fn test_configmap_without_dnssec_config() {
        let mut instance = create_test_instance("test");
        instance.spec.config.as_mut().unwrap().dnssec = None;

        let cm = build_configmap("test", "test-ns", &instance, None, None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        // Default behavior when no DNSSEC config is provided: no directive
        assert!(!options.contains("dnssec-validation"));
    }

    #[test]
    fn test_deployment_with_custom_image() {
        use crate::crd::ImageConfig;

        let mut instance = create_test_instance("test");
        instance.spec.image = Some(ImageConfig {
            image: Some("custom-registry/bind9:custom-tag".to_string()),
            image_pull_policy: Some("Always".to_string()),
            image_pull_secrets: None,
        });

        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let container = &deployment.spec.unwrap().template.spec.unwrap().containers[0];

        assert_eq!(
            container.image.as_deref(),
            Some("custom-registry/bind9:custom-tag")
        );
        assert_eq!(container.image_pull_policy.as_deref(), Some("Always"));
    }

    #[test]
    fn test_deployment_with_image_pull_secrets() {
        use crate::crd::ImageConfig;

        let mut instance = create_test_instance("test");
        instance.spec.image = Some(ImageConfig {
            image: None,
            image_pull_policy: None,
            image_pull_secrets: Some(vec!["secret1".to_string(), "secret2".to_string()]),
        });

        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();

        let secrets = pod_spec.image_pull_secrets.unwrap();
        assert_eq!(secrets.len(), 2);
        assert_eq!(secrets[0].name.as_str(), "secret1");
        assert_eq!(secrets[1].name.as_str(), "secret2");
    }

    #[test]
    fn test_deployment_with_default_replicas() {
        let mut instance = create_test_instance("test");
        instance.spec.replicas = None;

        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");

        // Should default to 1 replica
        assert_eq!(deployment.spec.unwrap().replicas, Some(1));
    }

    #[test]
    fn test_deployment_with_zero_replicas() {
        let mut instance = create_test_instance("test");
        instance.spec.replicas = Some(0);

        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");

        assert_eq!(deployment.spec.unwrap().replicas, Some(0));
    }

    #[test]
    fn test_deployment_with_custom_volumes() {
        use k8s_openapi::api::core::v1::{PersistentVolumeClaimVolumeSource, Volume};

        let mut instance = create_test_instance("test");
        instance.spec.volumes = Some(vec![Volume {
            name: "data-volume".to_string(),
            persistent_volume_claim: Some(PersistentVolumeClaimVolumeSource {
                claim_name: "my-pvc".to_string(),
                read_only: Some(false),
            }),
            ..Default::default()
        }]);

        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let volumes = deployment
            .spec
            .unwrap()
            .template
            .spec
            .unwrap()
            .volumes
            .unwrap();

        // Should have default volumes (zones, cache, config) plus custom volume
        assert!(volumes.iter().any(|v| v.name == "data-volume"));
        assert!(volumes.iter().any(|v| v.name == "zones"));
        assert!(volumes.iter().any(|v| v.name == "cache"));
        assert!(volumes.iter().any(|v| v.name == "config"));
    }

    #[test]
    fn test_deployment_with_custom_volume_mounts() {
        use k8s_openapi::api::core::v1::VolumeMount;

        let mut instance = create_test_instance("test");
        instance.spec.volume_mounts = Some(vec![VolumeMount {
            name: "data-volume".to_string(),
            mount_path: "/data".to_string(),
            read_only: Some(false),
            ..Default::default()
        }]);

        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();
        let mounts = pod_spec.containers[0].volume_mounts.as_ref().unwrap();

        // Should have custom mount
        assert!(mounts.iter().any(|m| m.name == "data-volume"));
        assert!(mounts.iter().any(|m| m.mount_path == "/data"));
    }

    #[test]
    fn test_deployment_container_has_correct_command() {
        let instance = create_test_instance("test");
        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let container = &deployment.spec.unwrap().template.spec.unwrap().containers[0];

        // Verify named command with correct flags
        assert_eq!(container.command.as_ref().unwrap()[0], "named");
        let args = container.args.as_ref().unwrap();
        assert!(args.contains(&"-c".to_string()));
        assert!(args.contains(&"/etc/bind/named.conf".to_string()));
        assert!(args.contains(&"-g".to_string())); // Foreground mode
    }

    #[test]
    fn test_deployment_has_tz_environment_variable() {
        let instance = create_test_instance("test");
        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let container = &deployment.spec.unwrap().template.spec.unwrap().containers[0];

        let env = container.env.as_ref().unwrap();
        let tz_var = env.iter().find(|e| e.name == "TZ").unwrap();
        assert_eq!(tz_var.value.as_deref(), Some("UTC"));
    }

    #[test]
    fn test_deployment_has_malloc_conf_environment_variable() {
        use crate::constants::BIND9_MALLOC_CONF;

        let instance = create_test_instance("test");
        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let container = &deployment.spec.unwrap().template.spec.unwrap().containers[0];

        let env = container.env.as_ref().unwrap();
        let malloc_conf_var = env.iter().find(|e| e.name == "MALLOC_CONF").unwrap();
        assert_eq!(malloc_conf_var.value.as_deref(), Some(BIND9_MALLOC_CONF));
    }

    #[test]
    fn test_deployment_probe_configuration() {
        let instance = create_test_instance("test");
        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let container = &deployment.spec.unwrap().template.spec.unwrap().containers[0];

        // Liveness probe
        let liveness = container.liveness_probe.as_ref().unwrap();
        assert_eq!(liveness.initial_delay_seconds, Some(30));
        assert_eq!(liveness.period_seconds, Some(10));
        assert_eq!(liveness.timeout_seconds, Some(5));
        assert_eq!(liveness.failure_threshold, Some(3));

        // Readiness probe: probed early and often, because a replacement pod
        // reaches its Service only once Ready (and through the zones-loaded
        // gate), so this sets how fast a lost pod is replaced in service.
        let readiness = container.readiness_probe.as_ref().unwrap();
        assert_eq!(readiness.initial_delay_seconds, Some(2));
        assert_eq!(readiness.period_seconds, Some(2));
        assert_eq!(readiness.timeout_seconds, Some(3));
        assert_eq!(readiness.failure_threshold, Some(3));
    }

    #[test]
    fn test_service_has_correct_type() {
        let instance = create_test_instance("test");

        let service = build_service(
            "test",
            "test-ns",
            &instance,
            instance.spec.bindcar_config.as_ref(),
            None,
        )
        .expect("build_service");

        assert_eq!(service.spec.unwrap().type_.as_deref(), Some("ClusterIP"));
    }

    #[test]
    fn test_service_port_target_ports() {
        let instance = create_test_instance("test");

        let service = build_service(
            "test",
            "test-ns",
            &instance,
            instance.spec.bindcar_config.as_ref(),
            None,
        )
        .expect("build_service");
        let ports = service.spec.unwrap().ports.unwrap();

        for port in &ports {
            let expected_port = if port.name.as_deref() == Some("http") {
                8080
            } else {
                5353 // DNS container port (named binds the unprivileged :5353)
            };
            assert_eq!(
                port.target_port,
                Some(k8s_openapi::apimachinery::pkg::util::intstr::IntOrString::Int(expected_port))
            );
        }
    }

    #[test]
    fn test_build_labels_with_special_characters() {
        let labels = build_labels("my-instance_v2.0");

        assert_eq!(labels.get("instance").unwrap(), "my-instance_v2.0");
    }

    #[test]
    fn test_build_labels_contains_all_recommended_labels() {
        let labels = build_labels("test");

        // Check all Kubernetes recommended labels
        assert!(labels.contains_key("app.kubernetes.io/name"));
        assert!(labels.contains_key("app.kubernetes.io/instance"));
        assert!(labels.contains_key("app.kubernetes.io/component"));
        assert!(labels.contains_key("app.kubernetes.io/managed-by"));

        assert_eq!(
            labels.get("app.kubernetes.io/component").unwrap(),
            "dns-server"
        );
    }

    #[test]
    fn test_configmap_with_multiple_acls() {
        let mut instance = create_test_instance("test");
        instance.spec.config.as_mut().unwrap().allow_query = Some(vec![
            "10.0.0.0/8".to_string(),
            "192.168.0.0/16".to_string(),
            "172.16.0.0/12".to_string(),
        ]);

        let cm = build_configmap("test", "test-ns", &instance, None, None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert!(options.contains("allow-query { 10.0.0.0/8; 192.168.0.0/16; 172.16.0.0/12; }"));
    }

    #[test]
    fn test_deployment_with_custom_namespace() {
        let instance = create_test_instance("test");
        let deployment = build_deployment(
            "test",
            "custom-namespace",
            &instance,
            None,
            None,
            "test-rndc-key",
        )
        .expect("build_deployment");

        assert_eq!(
            deployment.metadata.namespace.as_deref(),
            Some("custom-namespace")
        );
    }

    #[test]
    fn test_service_with_custom_namespace() {
        let instance = create_test_instance("test");
        let service = build_service(
            "test",
            "custom-namespace",
            &instance,
            instance.spec.bindcar_config.as_ref(),
            None,
        )
        .expect("build_service");

        assert_eq!(
            service.metadata.namespace.as_deref(),
            Some("custom-namespace")
        );
    }

    #[test]
    fn test_configmap_with_custom_namespace() {
        let instance = create_test_instance("test");
        let cm = build_configmap("test", "custom-namespace", &instance, None, None).unwrap();

        assert_eq!(cm.metadata.namespace.as_deref(), Some("custom-namespace"));
    }

    #[test]
    fn test_deployment_default_version() {
        let mut instance = create_test_instance("test");
        instance.spec.version = None;

        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let container = &deployment.spec.unwrap().template.spec.unwrap().containers[0];

        // Should default to 9.18
        assert_eq!(
            container.image.as_deref(),
            Some("internetsystemsconsortium/bind9:9.18")
        );
    }

    #[test]
    fn test_deployment_with_custom_image_overrides_version() {
        use crate::crd::ImageConfig;

        let mut instance = create_test_instance("test");
        instance.spec.version = Some("9.20".to_string());
        instance.spec.image = Some(ImageConfig {
            image: Some("custom/image:tag".to_string()),
            image_pull_policy: None,
            image_pull_secrets: None,
        });

        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let container = &deployment.spec.unwrap().template.spec.unwrap().containers[0];

        // Custom image should override version
        assert_eq!(container.image.as_deref(), Some("custom/image:tag"));
    }

    #[test]
    fn test_deployment_with_image_config_but_no_custom_image() {
        use crate::crd::ImageConfig;

        let mut instance = create_test_instance("test");
        instance.spec.version = Some("9.20".to_string());
        instance.spec.image = Some(ImageConfig {
            image: None,
            image_pull_policy: Some("Always".to_string()),
            image_pull_secrets: None,
        });

        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let container = &deployment.spec.unwrap().template.spec.unwrap().containers[0];

        // Should use version from spec
        assert_eq!(
            container.image.as_deref(),
            Some("internetsystemsconsortium/bind9:9.20")
        );
        assert_eq!(container.image_pull_policy.as_deref(), Some("Always"));
    }

    #[test]
    fn test_deployment_default_image_pull_policy() {
        let instance = create_test_instance("test");
        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let container = &deployment.spec.unwrap().template.spec.unwrap().containers[0];

        assert_eq!(container.image_pull_policy.as_deref(), Some("IfNotPresent"));
    }

    #[test]
    fn test_build_service_with_nodeport_type() {
        let instance = create_test_instance("test");
        let custom_config = crate::crd::ServiceConfig {
            spec: Some(ServiceSpec {
                type_: Some("NodePort".into()),
                ..Default::default()
            }),
            annotations: None,
        };
        let service = build_service(
            "test",
            "test-ns",
            &instance,
            instance.spec.bindcar_config.as_ref(),
            Some(&custom_config),
        )
        .expect("build_service");

        assert_eq!(service.metadata.name.as_deref(), Some("test"));
        assert_eq!(service.spec.unwrap().type_.as_deref(), Some("NodePort"));
    }

    #[test]
    fn test_build_service_with_loadbalancer_type() {
        let instance = create_test_instance("test");
        let custom_config = crate::crd::ServiceConfig {
            spec: Some(ServiceSpec {
                type_: Some("LoadBalancer".into()),
                load_balancer_ip: Some("192.168.1.100".into()),
                ..Default::default()
            }),
            annotations: None,
        };
        let service = build_service(
            "test",
            "test-ns",
            &instance,
            instance.spec.bindcar_config.as_ref(),
            Some(&custom_config),
        )
        .expect("build_service");

        let spec = service.spec.unwrap();
        assert_eq!(spec.type_.as_deref(), Some("LoadBalancer"));
        assert_eq!(spec.load_balancer_ip.as_deref(), Some("192.168.1.100"));
    }

    #[test]
    fn test_build_service_with_session_affinity() {
        let instance = create_test_instance("test");
        let custom_config = crate::crd::ServiceConfig {
            spec: Some(ServiceSpec {
                session_affinity: Some("ClientIP".into()),
                ..Default::default()
            }),
            annotations: None,
        };
        let service = build_service(
            "test",
            "test-ns",
            &instance,
            instance.spec.bindcar_config.as_ref(),
            Some(&custom_config),
        )
        .expect("build_service");

        let spec = service.spec.unwrap();
        assert_eq!(spec.session_affinity.as_deref(), Some("ClientIP"));
        // Should still have default type
        assert_eq!(spec.type_.as_deref(), Some("ClusterIP"));
    }

    #[test]
    fn test_build_service_defaults_to_clusterip() {
        let instance = create_test_instance("test");
        let service_none = build_service(
            "test",
            "test-ns",
            &instance,
            instance.spec.bindcar_config.as_ref(),
            None,
        )
        .expect("build_service");
        let custom_config = crate::crd::ServiceConfig {
            spec: Some(ServiceSpec {
                type_: Some("ClusterIP".into()),
                ..Default::default()
            }),
            annotations: None,
        };
        let service_clusterip = build_service(
            "test",
            "test-ns",
            &instance,
            instance.spec.bindcar_config.as_ref(),
            Some(&custom_config),
        )
        .expect("build_service");

        assert_eq!(
            service_none.spec.as_ref().unwrap().type_,
            service_clusterip.spec.as_ref().unwrap().type_
        );
    }

    #[test]
    fn test_build_service_partial_spec_merge() {
        let instance = create_test_instance("test");
        let custom_config = crate::crd::ServiceConfig {
            spec: Some(ServiceSpec {
                type_: Some("NodePort".into()),
                external_traffic_policy: Some("Local".into()),
                ..Default::default()
            }),
            annotations: None,
        };
        let service = build_service(
            "test",
            "test-ns",
            &instance,
            instance.spec.bindcar_config.as_ref(),
            Some(&custom_config),
        )
        .expect("build_service");

        let spec = service.spec.unwrap();
        assert_eq!(spec.type_.as_deref(), Some("NodePort"));
        assert_eq!(spec.external_traffic_policy.as_deref(), Some("Local"));
        // Ports should still be default (not affected by custom spec)
        assert_eq!(spec.ports.as_ref().unwrap().len(), 3);
    }

    #[test]
    fn test_build_service_with_annotations() {
        use std::collections::BTreeMap;

        let instance = create_test_instance("test");
        let mut annotations = BTreeMap::new();
        annotations.insert(
            "metallb.universe.tf/address-pool".to_string(),
            "my-pool".to_string(),
        );
        annotations.insert(
            "external-dns.alpha.kubernetes.io/hostname".to_string(),
            "ns1.example.com".to_string(),
        );

        let custom_config = crate::crd::ServiceConfig {
            spec: Some(ServiceSpec {
                type_: Some("LoadBalancer".into()),
                ..Default::default()
            }),
            annotations: Some(annotations.clone()),
        };
        let service = build_service(
            "test",
            "test-ns",
            &instance,
            instance.spec.bindcar_config.as_ref(),
            Some(&custom_config),
        )
        .expect("build_service");

        // Verify annotations are applied
        let svc_annotations = service.metadata.annotations.as_ref().unwrap();
        assert_eq!(
            svc_annotations.get("metallb.universe.tf/address-pool"),
            Some(&"my-pool".to_string())
        );
        assert_eq!(
            svc_annotations.get("external-dns.alpha.kubernetes.io/hostname"),
            Some(&"ns1.example.com".to_string())
        );

        // Verify spec is also applied
        assert_eq!(service.spec.unwrap().type_.as_deref(), Some("LoadBalancer"));
    }

    #[test]
    fn test_deployment_rndc_conf_volume_mount() {
        let instance = create_test_instance("rndc-test");
        let deployment = build_deployment(
            "rndc-test",
            "test-ns",
            &instance,
            None,
            None,
            "rndc-test-rndc-key",
        )
        .expect("build_deployment");

        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();
        let container = &pod_spec.containers[0];
        let mounts = container.volume_mounts.as_ref().unwrap();

        // Verify rndc.conf is mounted from the config ConfigMap
        let rndc_conf_mount = mounts
            .iter()
            .find(|m| m.mount_path == "/etc/bind/rndc.conf");
        assert!(rndc_conf_mount.is_some(), "rndc.conf mount not found");

        let mount = rndc_conf_mount.unwrap();
        assert_eq!(mount.name, "config");
        assert_eq!(mount.sub_path.as_deref(), Some("rndc.conf"));
        assert_eq!(mount.mount_path, "/etc/bind/rndc.conf");
    }

    #[test]
    fn test_configmap_contains_rndc_conf() {
        let instance = create_test_instance("rndc-test");
        let cm = build_configmap("rndc-test", "test-ns", &instance, None, None).unwrap();
        let data = cm.data.unwrap();

        // Verify rndc.conf is present in ConfigMap
        assert!(
            data.contains_key("rndc.conf"),
            "rndc.conf not found in ConfigMap"
        );

        // Verify rndc.conf content includes key file include
        let rndc_conf = data.get("rndc.conf").unwrap();
        assert!(
            rndc_conf.contains("include \"/etc/bind/keys/rndc.key\""),
            "rndc.conf should include the rndc.key file"
        );
    }

    #[test]
    fn test_rndc_key_volume_mount() {
        let instance = create_test_instance("rndc-test");
        let deployment = build_deployment(
            "rndc-test",
            "test-ns",
            &instance,
            None,
            None,
            "rndc-test-rndc-key",
        )
        .expect("build_deployment");

        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();
        let container = &pod_spec.containers[0];
        let mounts = container.volume_mounts.as_ref().unwrap();

        // Verify rndc key directory is mounted from Secret
        let rndc_key_mount = mounts.iter().find(|m| m.mount_path == "/etc/bind/keys");
        assert!(rndc_key_mount.is_some(), "rndc key mount not found");

        let mount = rndc_key_mount.unwrap();
        assert_eq!(mount.name, "rndc-key");
        assert_eq!(mount.mount_path, "/etc/bind/keys");
        assert_eq!(mount.read_only, Some(true));
    }

    #[test]
    fn test_rndc_key_volume_source() {
        let instance = create_test_instance("rndc-test");
        let deployment = build_deployment(
            "rndc-test",
            "test-ns",
            &instance,
            None,
            None,
            "rndc-test-rndc-key",
        )
        .expect("build_deployment");

        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();
        let volumes = pod_spec.volumes.unwrap();

        // Verify rndc-key volume is backed by a Secret
        let rndc_key_volume = volumes.iter().find(|v| v.name == "rndc-key");
        assert!(rndc_key_volume.is_some(), "rndc-key volume not found");

        let volume = rndc_key_volume.unwrap();
        assert!(
            volume.secret.is_some(),
            "rndc-key volume should be a Secret"
        );

        let secret_source = volume.secret.as_ref().unwrap();
        assert_eq!(
            secret_source.secret_name.as_deref(),
            Some("rndc-test-rndc-key")
        );
    }

    #[test]
    fn test_build_deployment_uses_resolved_rndc_secret_name() {
        // When the reconciler resolves an rndcKey.secretRef (or inline secret
        // name), that resolved name must flow into BOTH the rndc-key volume
        // and the bindcar env secretKeyRefs — not the auto-generated
        // `{name}-rndc-key` default.
        let instance = create_test_instance("rndc-test");
        let deployment = build_deployment(
            "rndc-test",
            "test-ns",
            &instance,
            None,
            None,
            "user-managed-rndc-secret",
        )
        .expect("build_deployment");

        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();

        // Volume must reference the resolved Secret name.
        let rndc_volume = pod_spec
            .volumes
            .as_ref()
            .unwrap()
            .iter()
            .find(|v| v.name == "rndc-key")
            .expect("rndc-key volume must exist");
        assert_eq!(
            rndc_volume.secret.as_ref().unwrap().secret_name.as_deref(),
            Some("user-managed-rndc-secret"),
            "rndc-key volume must use the resolved Secret name"
        );

        // bindcar env secretKeyRefs must reference the resolved Secret name.
        let api = pod_spec
            .containers
            .iter()
            .find(|c| c.name == "api")
            .expect("api sidecar must exist");
        for env_name in ["RNDC_SECRET", "RNDC_ALGORITHM"] {
            let env = api
                .env
                .as_ref()
                .unwrap()
                .iter()
                .find(|e| e.name == env_name)
                .unwrap_or_else(|| panic!("{env_name} env var must exist"));
            let secret_ref = env
                .value_from
                .as_ref()
                .and_then(|v| v.secret_key_ref.as_ref())
                .unwrap_or_else(|| panic!("{env_name} must use a secretKeyRef"));
            assert_eq!(
                secret_ref.name, "user-managed-rndc-secret",
                "{env_name} secretKeyRef must use the resolved Secret name"
            );
        }
    }

    // =====================================================
    // forwarders / listenOn / listenOnV6 rendering
    // =====================================================

    #[test]
    fn test_options_conf_default_listen_on_any_and_no_forwarders() {
        let instance = create_test_instance("test");
        let cm = build_configmap("test", "test-ns", &instance, None, None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert!(
            options.contains("listen-on port 5353 { any; };"),
            "default listen-on must be `any` on port 53, got: {options}"
        );
        assert!(
            options.contains("listen-on-v6 port 5353 { any; };"),
            "default listen-on-v6 must be `any` on port 53, got: {options}"
        );
        assert!(
            !options.contains("forwarders"),
            "no forwarders block must be rendered when unset, got: {options}"
        );
    }

    #[test]
    fn test_options_conf_renders_forwarders() {
        let mut instance = create_test_instance("test");
        instance.spec.config.as_mut().unwrap().forwarders =
            Some(vec!["8.8.8.8".to_string(), "8.8.4.4".to_string()]);

        let cm = build_configmap("test", "test-ns", &instance, None, None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert_eq!(
            forwarders_of(&options),
            ["8.8.8.8", "8.8.4.4"],
            "forwarders block must be rendered from spec.config.forwarders, got: {options}"
        );
    }

    #[test]
    fn test_options_conf_empty_forwarders_renders_nothing() {
        let mut instance = create_test_instance("test");
        instance.spec.config.as_mut().unwrap().forwarders = Some(vec![]);

        let cm = build_configmap("test", "test-ns", &instance, None, None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert!(
            !options.contains("forwarders"),
            "empty forwarders list must render nothing, got: {options}"
        );
    }

    #[test]
    fn test_options_conf_rejects_invalid_forwarder() {
        // A forwarder that is not a plain IP address (e.g. a config-injection
        // payload) must be rejected, not rendered into named.conf.options.
        let mut instance = create_test_instance("test");
        instance.spec.config.as_mut().unwrap().forwarders =
            Some(vec!["8.8.8.8; }; zone \"evil\" {".to_string()]);

        let result = build_configmap("test", "test-ns", &instance, None, None);
        assert!(result.is_err(), "invalid forwarder must be rejected");
    }

    #[test]
    fn test_options_conf_renders_custom_listen_on() {
        let mut instance = create_test_instance("test");
        {
            let config = instance.spec.config.as_mut().unwrap();
            config.listen_on = Some(vec!["10.0.0.1".to_string(), "127.0.0.1".to_string()]);
            config.listen_on_v6 = Some(vec!["::1".to_string()]);
        }

        let cm = build_configmap("test", "test-ns", &instance, None, None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert!(
            options.contains("listen-on port 5353 { 10.0.0.1; 127.0.0.1; };"),
            "listen-on must render spec.config.listenOn, got: {options}"
        );
        assert!(
            options.contains("listen-on-v6 port 5353 { ::1; };"),
            "listen-on-v6 must render spec.config.listenOnV6, got: {options}"
        );
        assert!(
            !options.contains("listen-on port 5353 { any; };"),
            "default listen-on must be replaced when listenOn is set, got: {options}"
        );
    }

    #[test]
    fn test_options_conf_rejects_invalid_listen_on_entry() {
        let mut instance = create_test_instance("test");
        instance.spec.config.as_mut().unwrap().listen_on =
            Some(vec!["any; }; zone \"evil\" {".to_string()]);

        let result = build_configmap("test", "test-ns", &instance, None, None);
        assert!(result.is_err(), "invalid listen-on entry must be rejected");
    }

    /// A cluster with `spec.common.global` for options-conf precedence tests.
    fn cluster_with_global(global: Bind9Config) -> Bind9Cluster {
        let mut cluster = create_test_cluster("test-cluster", "test-ns");
        cluster.spec.common.global = Some(global);
        cluster
    }

    /// An instance whose `spec.config` block exists but sets nothing, so every
    /// option must fall back to the cluster `spec.common.global` level.
    fn instance_with_empty_config(name: &str) -> Bind9Instance {
        let mut instance = create_test_instance(name);
        instance.spec.config = Some(Bind9Config {
            rate_limit: None,
            recursion: None,
            allow_query: None,
            allow_transfer: None,
            dnssec: None,
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        });
        instance
    }

    #[test]
    fn test_options_conf_falls_back_to_global_config() {
        let instance = instance_with_empty_config("test");
        let cluster = cluster_with_global(Bind9Config {
            rate_limit: None,
            recursion: Some(true),
            allow_query: Some(vec!["10.0.0.0/8".to_string()]),
            allow_transfer: Some(vec!["10.1.0.0/16".to_string()]),
            dnssec: Some(DNSSECConfig {
                validation: Some(false),
                signing: None,
            }),
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        });

        let cm = build_configmap("test", "test-ns", &instance, Some(&cluster), None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert!(
            options.contains("recursion yes;"),
            "recursion must fall back to global, got: {options}"
        );
        assert!(
            options.contains("allow-query { 10.0.0.0/8; };"),
            "allow-query must fall back to global, got: {options}"
        );
        assert!(
            options.contains("allow-transfer { 10.1.0.0/16; };"),
            "allow-transfer must fall back to global, got: {options}"
        );
        assert!(
            options.contains("dnssec-validation no;"),
            "an instance config block silent on dnssec must take the global value, got: {options}"
        );
        assert!(
            !options.contains("{{"),
            "no template placeholder may survive substitution, got: {options}"
        );
    }

    #[test]
    fn test_options_conf_role_allow_transfer_beats_global() {
        let instance = instance_with_empty_config("test");
        let cluster = cluster_with_global(Bind9Config {
            rate_limit: None,
            recursion: None,
            allow_query: None,
            allow_transfer: Some(vec!["10.1.0.0/16".to_string()]),
            dnssec: None,
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        });
        let role_acls = vec!["192.168.0.0/24".to_string()];

        let cm = build_configmap(
            "test",
            "test-ns",
            &instance,
            Some(&cluster),
            Some(&role_acls),
        )
        .unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert!(
            options.contains("allow-transfer { 192.168.0.0/24; };"),
            "role-specific allow-transfer must override global, got: {options}"
        );
        assert!(
            !options.contains("10.1.0.0/16"),
            "global allow-transfer must not render when role overrides it, got: {options}"
        );
    }

    /// With signing on, BIND must keep its DNSSEC keys in the directory the
    /// key volume is mounted at. Without `key-directory` it writes them to
    /// its working directory, a scratch volume, and the mount goes unused.
    #[test]
    fn test_options_conf_signing_sets_key_directory_to_the_key_mount() {
        let mut instance = create_test_instance("test");
        instance.spec.config = None;
        let cluster =
            cluster_with_global(dnssec_signing_config(Some("core-dns"), None, None, None));

        let cm = build_configmap("test", "test-ns", &instance, Some(&cluster), None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert!(
            options.contains("key-directory \"/var/cache/bind/keys\";"),
            "signing must point key-directory at the key volume, got: {options}"
        );
    }

    #[test]
    fn test_options_conf_without_signing_has_no_key_directory() {
        let mut instance = create_test_instance("test");
        instance.spec.config = None;

        let cm = build_configmap("test", "test-ns", &instance, None, None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert!(!options.contains("key-directory"), "got: {options}");
    }

    #[test]
    fn test_options_conf_no_config_section_global_dnssec_false_renders_no() {
        // ADR-0007: global `dnssec.validation: false` must render an explicit
        // `dnssec-validation no;` whether or not the instance has a `config`
        // block. (Historically the no-config-block case emitted nothing, and
        // named's default of `auto` silently turned validation back ON.)
        let mut instance = create_test_instance("test");
        instance.spec.config = None;
        let cluster = cluster_with_global(Bind9Config {
            rate_limit: None,
            recursion: None,
            allow_query: None,
            allow_transfer: None,
            dnssec: Some(DNSSECConfig {
                validation: Some(false),
                signing: None,
            }),
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        });

        let cm = build_configmap("test", "test-ns", &instance, Some(&cluster), None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert!(
            options.contains("dnssec-validation no;"),
            "global validation=false must render an explicit directive even with no instance config block (ADR-0007), got: {options}"
        );
    }

    #[test]
    fn test_options_conf_no_config_section_no_dnssec_anywhere_emits_no_directive() {
        // With `dnssec` configured at NEITHER level, no directive is emitted
        // and named's own default (`auto`) applies.
        let mut instance = create_test_instance("test");
        instance.spec.config = None;
        let cluster = cluster_with_global(Bind9Config {
            rate_limit: None,
            recursion: None,
            allow_query: None,
            allow_transfer: None,
            dnssec: None,
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        });

        let cm = build_configmap("test", "test-ns", &instance, Some(&cluster), None).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert!(
            !options.contains("dnssec-validation"),
            "no dnssec config at either level must emit no directive, got: {options}"
        );
    }

    #[test]
    fn test_cluster_options_conf_allow_transfer_deny_by_default() {
        // ADR-0007: the cluster-level builder gets the same deny-by-default
        // as the instance-level builder (#466). On BIND 9.18 an absent
        // allow-transfer allows AXFR to ANY host.
        use crate::bind9_resources::build_cluster_configmap;

        let cluster = cluster_with_global(Bind9Config {
            rate_limit: None,
            recursion: None,
            allow_query: None,
            allow_transfer: None,
            dnssec: None,
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        });

        let cm = build_cluster_configmap("test-cluster", "test-ns", &cluster).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert!(
            options.contains("allow-transfer { none; };"),
            "cluster options must deny transfers when no ACL is configured (ADR-0007), got: {options}"
        );
    }

    #[test]
    fn test_cluster_options_conf_allow_transfer_empty_list_renders_none() {
        use crate::bind9_resources::build_cluster_configmap;

        let cluster = cluster_with_global(Bind9Config {
            rate_limit: None,
            recursion: None,
            allow_query: None,
            allow_transfer: Some(vec![]),
            dnssec: None,
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        });

        let cm = build_cluster_configmap("test-cluster", "test-ns", &cluster).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert!(
            options.contains("allow-transfer { none; };"),
            "an explicitly empty cluster allow_transfer must render none, got: {options}"
        );
    }

    #[test]
    fn test_cluster_options_conf_allow_transfer_global_acl_renders() {
        use crate::bind9_resources::build_cluster_configmap;

        let cluster = cluster_with_global(Bind9Config {
            rate_limit: None,
            recursion: None,
            allow_query: None,
            allow_transfer: Some(vec!["10.1.0.0/16".to_string()]),
            dnssec: None,
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        });

        let cm = build_cluster_configmap("test-cluster", "test-ns", &cluster).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert!(
            options.contains("allow-transfer { 10.1.0.0/16; };"),
            "an explicit cluster allow_transfer ACL must render, got: {options}"
        );
        assert!(
            !options.contains("allow-transfer { none; };"),
            "the deny-by-default must not render alongside an explicit ACL, got: {options}"
        );
    }

    #[test]
    fn test_cluster_options_conf_renders_forwarders_and_listen_on() {
        use crate::bind9_resources::build_cluster_configmap;
        use crate::crd::{Bind9Cluster, Bind9ClusterCommonSpec, Bind9ClusterSpec};

        let cluster = Bind9Cluster {
            metadata: ObjectMeta {
                name: Some("test-cluster".to_string()),
                namespace: Some("test-ns".to_string()),
                ..Default::default()
            },
            spec: Bind9ClusterSpec {
                common: Bind9ClusterCommonSpec {
                    version: None,
                    primary: None,
                    secondary: None,
                    image: None,
                    config_map_refs: None,
                    global: Some(Bind9Config {
                        rate_limit: None,
                        recursion: Some(true),
                        allow_query: None,
                        allow_transfer: None,
                        dnssec: None,
                        forwarders: Some(vec!["1.1.1.1".to_string()]),
                        listen_on: Some(vec!["10.1.2.3".to_string()]),
                        listen_on_v6: Some(vec!["none".to_string()]),
                        rndc_secret_ref: None,
                        bindcar_config: None,
                    }),
                    rndc_secret_refs: None,
                    acls: None,
                    volumes: None,
                    volume_mounts: None,
                },
            },
            status: None,
        };

        let cm = build_cluster_configmap("test-cluster", "test-ns", &cluster).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert_eq!(
            forwarders_of(&options),
            ["1.1.1.1"],
            "cluster-level forwarders must be rendered, got: {options}"
        );
        assert!(
            options.contains("listen-on port 5353 { 10.1.2.3; };"),
            "cluster-level listen-on must be rendered, got: {options}"
        );
        assert!(
            options.contains("listen-on-v6 port 5353 { none; };"),
            "cluster-level listen-on-v6 must be rendered, got: {options}"
        );
    }

    #[test]
    fn test_cluster_options_conf_default_listen_on_any() {
        use crate::bind9_resources::build_cluster_configmap;
        use crate::crd::{Bind9Cluster, Bind9ClusterCommonSpec, Bind9ClusterSpec};

        let cluster = Bind9Cluster {
            metadata: ObjectMeta {
                name: Some("test-cluster".to_string()),
                namespace: Some("test-ns".to_string()),
                ..Default::default()
            },
            spec: Bind9ClusterSpec {
                common: Bind9ClusterCommonSpec {
                    version: None,
                    primary: None,
                    secondary: None,
                    image: None,
                    config_map_refs: None,
                    global: None,
                    rndc_secret_refs: None,
                    acls: None,
                    volumes: None,
                    volume_mounts: None,
                },
            },
            status: None,
        };

        let cm = build_cluster_configmap("test-cluster", "test-ns", &cluster).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert!(
            options.contains("listen-on port 5353 { any; };"),
            "cluster default listen-on must be `any`, got: {options}"
        );
        assert!(
            options.contains("listen-on-v6 port 5353 { any; };"),
            "cluster default listen-on-v6 must be `any`, got: {options}"
        );
        assert!(
            !options.contains("forwarders"),
            "no forwarders block by default, got: {options}"
        );
    }

    #[test]
    fn test_cluster_options_conf_substitutes_rate_limit_placeholder() {
        // Regression: #466 added {{RATE_LIMIT}} to named.conf.options.tmpl but only
        // substituted it in the instance-level builder. The cluster-level builder
        // shipped the literal placeholder, and named exits on the syntax error
        // ("'}' expected near '{'"), crash-looping every operand pod.
        use crate::bind9_resources::build_cluster_configmap;
        use crate::crd::{Bind9Cluster, Bind9ClusterCommonSpec, Bind9ClusterSpec};

        let cluster = Bind9Cluster {
            metadata: ObjectMeta {
                name: Some("test-cluster".to_string()),
                namespace: Some("test-ns".to_string()),
                ..Default::default()
            },
            spec: Bind9ClusterSpec {
                common: Bind9ClusterCommonSpec {
                    version: None,
                    primary: None,
                    secondary: None,
                    image: None,
                    config_map_refs: None,
                    global: None,
                    rndc_secret_refs: None,
                    acls: None,
                    volumes: None,
                    volume_mounts: None,
                },
            },
            status: None,
        };

        let cm = build_cluster_configmap("test-cluster", "test-ns", &cluster).unwrap();
        let options = cm.data.unwrap().get("named.conf.options").unwrap().clone();

        assert_eq!(
            rrl_responses_per_second(&options),
            Some(15),
            "cluster default RRL must be rendered, got: {options}"
        );
        assert!(
            !options.contains("{{"),
            "no template placeholder may survive substitution, got: {options}"
        );
    }

    #[test]
    fn test_service_api_port_default() {
        // Test default API port (8080) when no bindcar_config is specified
        let instance = create_test_instance("test");

        let service = build_service(
            "test",
            "test-ns",
            &instance,
            instance.spec.bindcar_config.as_ref(),
            None,
        )
        .expect("build_service");
        let ports = service.spec.unwrap().ports.unwrap();

        let http_port = ports
            .iter()
            .find(|p| p.name.as_deref() == Some("http"))
            .unwrap();

        assert_eq!(http_port.port, 80, "External port should be 80");
        // Target port should be 8080 (default)
        assert_eq!(
            http_port.target_port.as_ref().map(|p| match p {
                k8s_openapi::apimachinery::pkg::util::intstr::IntOrString::Int(i) => i,
                k8s_openapi::apimachinery::pkg::util::intstr::IntOrString::String(_) => &0,
            }),
            Some(&8080),
            "Default target port should be 8080"
        );
    }

    #[test]
    fn test_service_api_port_custom() {
        // Test custom API container port via bindcar_config
        let mut instance = create_test_instance("test");
        instance.spec.bindcar_config = Some(crate::crd::BindcarConfig {
            image: None,
            image_pull_policy: None,
            resources: None,
            port: Some(9090),
            service_spec: None,
            env_vars: None,
            log_level: None,
            tls: None,
        });

        let service = build_service(
            "test",
            "test-ns",
            &instance,
            instance.spec.bindcar_config.as_ref(),
            None,
        )
        .expect("build_service");
        let ports = service.spec.unwrap().ports.unwrap();

        let http_port = ports
            .iter()
            .find(|p| p.name.as_deref() == Some("http"))
            .unwrap();

        assert_eq!(http_port.port, 80, "Service port should default to 80");
        // Target port should be custom container port value
        assert_eq!(
            http_port.target_port.as_ref().map(|p| match p {
                k8s_openapi::apimachinery::pkg::util::intstr::IntOrString::Int(i) => i,
                k8s_openapi::apimachinery::pkg::util::intstr::IntOrString::String(_) => &0,
            }),
            Some(&9090),
            "Custom target port should be 9090"
        );
    }

    #[test]
    fn test_service_with_bindcar_service_spec() {
        // Test custom Service spec via bindcar_config.service_spec
        use k8s_openapi::api::core::v1::{ServicePort, ServiceSpec};
        use k8s_openapi::apimachinery::pkg::util::intstr::IntOrString;

        let mut instance = create_test_instance("test");
        instance.spec.bindcar_config = Some(crate::crd::BindcarConfig {
            image: None,
            image_pull_policy: None,
            resources: None,
            port: Some(8080),
            service_spec: Some(ServiceSpec {
                type_: Some("NodePort".into()),
                ports: Some(vec![ServicePort {
                    name: Some("http".into()),
                    port: 8000,
                    target_port: Some(IntOrString::Int(8080)),
                    node_port: Some(30080),
                    protocol: Some("TCP".into()),
                    ..Default::default()
                }]),
                ..Default::default()
            }),
            env_vars: None,
            log_level: None,
            tls: None,
        });

        let service = build_service(
            "test",
            "test-ns",
            &instance,
            instance.spec.bindcar_config.as_ref(),
            None,
        )
        .expect("build_service");
        let spec = service.spec.unwrap();

        // Verify service type was overridden
        assert_eq!(
            spec.type_.as_deref(),
            Some("NodePort"),
            "Service type should be NodePort from bindcar config"
        );

        // Verify http port was customized
        let ports = spec.ports.unwrap();
        let http_port = ports
            .iter()
            .find(|p| p.name.as_deref() == Some("http"))
            .unwrap();

        assert_eq!(http_port.port, 8000, "Service port should be 8000");
        assert_eq!(http_port.node_port, Some(30080), "NodePort should be 30080");
    }

    #[test]
    fn test_deployment_includes_api_sidecar() {
        // Test that deployment includes the API sidecar container
        let instance = create_test_instance("test");

        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();
        let containers = pod_spec.containers;

        assert_eq!(
            containers.len(),
            2,
            "Should have 2 containers: BIND9 and API sidecar"
        );

        // Check BIND9 container
        let bind9_container = containers.iter().find(|c| c.name == "bind9");
        assert!(bind9_container.is_some(), "BIND9 container should exist");

        // Check API sidecar container
        let api_container = containers.iter().find(|c| c.name == "api");
        assert!(
            api_container.is_some(),
            "API sidecar container should exist"
        );

        let api = api_container.unwrap();
        assert!(
            api.image.as_ref().unwrap().contains("bindcar"),
            "API container should use bindcar image"
        );

        // Verify API container has correct port
        let api_ports = api.ports.as_ref().unwrap();
        assert_eq!(api_ports.len(), 1);
        assert_eq!(api_ports[0].name.as_deref(), Some("http"));
        assert_eq!(
            api_ports[0].container_port, 8080,
            "API container port should be 8080"
        );
    }

    #[test]
    fn test_api_sidecar_shares_volumes() {
        // Test that API sidecar mounts the same volumes as BIND9
        let instance = create_test_instance("test");

        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();
        let containers = pod_spec.containers;

        let api_container = containers.iter().find(|c| c.name == "api").unwrap();
        let volume_mounts = api_container.volume_mounts.as_ref().unwrap();

        // Verify cache volume is mounted
        let cache_mount = volume_mounts.iter().find(|m| m.name == "cache");
        assert!(cache_mount.is_some(), "API should mount cache volume");
        assert_eq!(
            cache_mount.unwrap().mount_path,
            "/var/cache/bind",
            "Cache should be mounted at /var/cache/bind"
        );

        // Verify rndc-key volume is mounted (read-only)
        let key_mount = volume_mounts.iter().find(|m| m.name == "rndc-key");
        assert!(key_mount.is_some(), "API should mount rndc-key volume");
        assert_eq!(
            key_mount.unwrap().mount_path,
            "/etc/bind/keys",
            "RNDC keys should be mounted at /etc/bind/keys"
        );
        assert_eq!(
            key_mount.unwrap().read_only,
            Some(true),
            "RNDC key volume should be read-only for API"
        );

        // bindcar 0.7.0 runs with a read-only root filesystem and writes its
        // TSIG key file to TMPDIR, so /tmp must be a writable mount.
        let tmp_mount = volume_mounts.iter().find(|m| m.name == "tmp");
        assert!(
            tmp_mount.is_some(),
            "API should mount a writable tmp volume"
        );
        assert_eq!(tmp_mount.unwrap().mount_path, "/tmp");
    }

    // ============================================================
    // bindcar 0.7.0 migration: auth (Mode B) + PSA `restricted`
    // ============================================================

    #[test]
    fn test_named_container_drops_all_caps_and_seccomp() {
        // named binds the unprivileged DNS port 5353, so it needs NO added
        // capabilities — it drops ALL and adds none back, running with a
        // RuntimeDefault seccomp profile and a non-root UID (strictest posture
        // under PSA `restricted`).
        let instance = create_test_instance("test");
        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();
        let named = pod_spec
            .containers
            .iter()
            .find(|c| c.name == "bind9")
            .unwrap();

        // Container binds DNS on the unprivileged 5353.
        let ports = named.ports.as_ref().unwrap();
        assert!(
            ports
                .iter()
                .any(|p| p.name.as_deref() == Some("dns-tcp") && p.container_port == 5353),
            "named should bind dns-tcp on 5353"
        );

        let sc = named.security_context.as_ref().unwrap();
        let caps = sc.capabilities.as_ref().unwrap();
        assert_eq!(caps.drop.as_ref().unwrap(), &vec!["ALL".to_string()]);
        assert!(
            caps.add.is_none(),
            "named must not add back any capability on the unprivileged 5353"
        );
        assert_eq!(sc.allow_privilege_escalation, Some(false));
        assert_eq!(sc.run_as_non_root, Some(true));
        assert_eq!(sc.seccomp_profile.as_ref().unwrap().type_, "RuntimeDefault");
    }

    #[test]
    fn test_bindcar_sidecar_is_psa_restricted() {
        // The sidecar binds no privileged port, so it keeps the strictest
        // posture: drop ALL (no add), read-only root filesystem, RuntimeDefault
        // seccomp, non-root.
        let instance = create_test_instance("test");
        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();
        let api = pod_spec
            .containers
            .iter()
            .find(|c| c.name == "api")
            .unwrap();

        let sc = api.security_context.as_ref().unwrap();
        assert_eq!(sc.read_only_root_filesystem, Some(true));
        assert_eq!(sc.allow_privilege_escalation, Some(false));
        assert_eq!(sc.run_as_non_root, Some(true));
        let caps = sc.capabilities.as_ref().unwrap();
        assert_eq!(caps.drop.as_ref().unwrap(), &vec!["ALL".to_string()]);
        assert!(
            caps.add.is_none(),
            "sidecar must not add any capability (no privileged port)"
        );
        assert_eq!(sc.seccomp_profile.as_ref().unwrap().type_, "RuntimeDefault");
    }

    #[test]
    fn test_pod_security_context_has_seccomp() {
        let instance = create_test_instance("test");
        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();
        let sc = pod_spec.security_context.as_ref().unwrap();
        assert_eq!(sc.run_as_non_root, Some(true));
        assert_eq!(sc.seccomp_profile.as_ref().unwrap().type_, "RuntimeDefault");
    }

    #[test]
    fn test_bindcar_env_targets_operator_sa_and_audience() {
        // Under bindcar 0.7.0 Mode B, the allow-list must name the *caller*
        // (the operator SA), and the operator presents a `bindcar`-audience
        // token, so BIND_TOKEN_AUDIENCES must match. TMPDIR must point at the
        // writable /tmp mount.
        let instance = create_test_instance("test");
        let deployment =
            build_deployment("test", "test-ns", &instance, None, None, "test-rndc-key")
                .expect("build_deployment");
        let pod_spec = deployment.spec.unwrap().template.spec.unwrap();
        let api = pod_spec
            .containers
            .iter()
            .find(|c| c.name == "api")
            .unwrap();
        let env = api.env.as_ref().unwrap();

        let get = |name: &str| {
            env.iter()
                .find(|e| e.name == name)
                .and_then(|e| e.value.clone())
        };

        let allowed = get("BIND_ALLOWED_SERVICE_ACCOUNTS").unwrap();
        assert!(
            allowed.starts_with("system:serviceaccount:") && allowed.ends_with(":bindy"),
            "allow-list must name the operator SA (…:bindy), got {allowed}"
        );
        assert_eq!(get("BIND_TOKEN_AUDIENCES").as_deref(), Some("bindcar"));
        assert_eq!(get("TMPDIR").as_deref(), Some("/tmp"));
    }

    // DNSSEC Policy Generation Tests

    #[test]
    fn test_dnssec_policies_disabled() {
        // No DNSSEC config at all
        let result = generate_dnssec_policies(None, None).expect("valid DNSSEC config must render");
        assert_eq!(
            result, "",
            "Should return empty string when no DNSSEC config"
        );

        // DNSSEC config exists but signing is not enabled
        let config = Bind9Config {
            rate_limit: None,
            recursion: Some(false),
            allow_query: None,
            allow_transfer: None,
            dnssec: Some(DNSSECConfig {
                validation: Some(true),
                signing: None,
            }),
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        };
        let result =
            generate_dnssec_policies(Some(&config), None).expect("valid DNSSEC config must render");
        assert_eq!(
            result, "",
            "Should return empty string when signing is not configured"
        );

        // DNSSEC signing explicitly disabled
        let config = Bind9Config {
            rate_limit: None,
            recursion: Some(false),
            allow_query: None,
            allow_transfer: None,
            dnssec: Some(DNSSECConfig {
                validation: Some(true),
                signing: Some(crate::crd::DNSSECSigningConfig {
                    enabled: false,
                    policy: None,
                    algorithm: None,
                    ksk_lifetime: None,
                    zsk_lifetime: None,
                    nsec3: None,
                    nsec3_salt: None,
                    nsec3_iterations: None,
                    keys_from: None,
                    auto_generate: None,
                    export_to_secret: None,
                }),
            }),
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        };
        let result =
            generate_dnssec_policies(Some(&config), None).expect("valid DNSSEC config must render");
        assert_eq!(
            result, "",
            "Should return empty string when signing is explicitly disabled"
        );
    }

    #[test]
    fn test_dnssec_policies_enabled_with_defaults() {
        // DNSSEC signing enabled with minimal config (all defaults)
        let config = Bind9Config {
            rate_limit: None,
            recursion: Some(false),
            allow_query: None,
            allow_transfer: None,
            dnssec: Some(DNSSECConfig {
                validation: Some(true),
                signing: Some(crate::crd::DNSSECSigningConfig {
                    enabled: true,
                    policy: None,
                    algorithm: None,
                    ksk_lifetime: None,
                    zsk_lifetime: None,
                    nsec3: None,
                    nsec3_salt: None,
                    nsec3_iterations: None,
                    keys_from: None,
                    auto_generate: None,
                    export_to_secret: None,
                }),
            }),
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        };
        let result =
            generate_dnssec_policies(Some(&config), None).expect("valid DNSSEC config must render");

        // Verify the result contains expected default values
        // Not "default": BIND reserves that name for its built-in policy and
        // refuses to load a named.conf that redefines it.
        assert!(
            result.contains("dnssec-policy \"bindy\""),
            "Should use bindy's own default policy name, got: {result}"
        );
        assert!(
            result.contains("algorithm ECDSAP256SHA256"),
            "Should use default algorithm"
        );
        assert!(
            result.contains("lifetime unlimited"),
            "Should use unlimited lifetime by default"
        );
        // BIND 9.18 has no `nsec` statement in dnssec-policy: NSEC is selected
        // by omitting `nsec3param` entirely.
        assert!(
            !result.contains("nsec"),
            "NSEC default must be expressed by omitting nsec3param, got: {result}"
        );
    }

    #[test]
    fn test_dnssec_policies_enabled_with_custom_values() {
        // DNSSEC signing enabled with custom values
        let config = Bind9Config {
            rate_limit: None,
            recursion: Some(false),
            allow_query: None,
            allow_transfer: None,
            dnssec: Some(DNSSECConfig {
                validation: Some(true),
                signing: Some(crate::crd::DNSSECSigningConfig {
                    enabled: true,
                    policy: Some("high-security".to_string()),
                    algorithm: Some("ECDSAP384SHA384".to_string()),
                    ksk_lifetime: Some("365d".to_string()),
                    zsk_lifetime: Some("90d".to_string()),
                    nsec3: Some(false), // Explicitly use NSEC
                    nsec3_salt: None,
                    nsec3_iterations: None,
                    keys_from: None,
                    auto_generate: None,
                    export_to_secret: None,
                }),
            }),
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        };
        let result =
            generate_dnssec_policies(Some(&config), None).expect("valid DNSSEC config must render");

        // Verify the result contains custom values
        assert!(
            result.contains("dnssec-policy \"high-security\""),
            "Should use custom policy name"
        );
        assert!(
            result.contains("algorithm ECDSAP384SHA384"),
            "Should use custom algorithm"
        );
        assert!(
            result.contains("ksk lifetime 365d"),
            "Should use custom KSK lifetime"
        );
        assert!(
            result.contains("zsk lifetime 90d"),
            "Should use custom ZSK lifetime"
        );
        // NSEC (nsec3: false) must render no `nsec`/`nsec3param` statement at
        // all — `nsec;` is not valid BIND 9.18 dnssec-policy grammar.
        assert!(
            !result.contains("nsec"),
            "NSEC must be expressed by omitting nsec3param, got: {result}"
        );
    }

    #[test]
    fn test_dnssec_policies_falls_back_to_global_when_instance_has_no_dnssec() {
        // Global config enables signing.
        let global_config = Bind9Config {
            rate_limit: None,
            recursion: Some(false),
            allow_query: None,
            allow_transfer: None,
            dnssec: Some(DNSSECConfig {
                validation: Some(true),
                signing: Some(crate::crd::DNSSECSigningConfig {
                    enabled: true,
                    policy: Some("global-policy".to_string()),
                    algorithm: None,
                    ksk_lifetime: None,
                    zsk_lifetime: None,
                    nsec3: None,
                    nsec3_salt: None,
                    nsec3_iterations: None,
                    keys_from: None,
                    auto_generate: None,
                    export_to_secret: None,
                }),
            }),
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        };

        // Instance config exists but carries no dnssec block at all.
        let instance_config = Bind9Config {
            rate_limit: None,
            recursion: Some(true),
            allow_query: None,
            allow_transfer: None,
            dnssec: None,
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        };

        let result = generate_dnssec_policies(Some(&global_config), Some(&instance_config))
            .expect("valid DNSSEC config must render");

        // Must fall back to global config, matching get_dnssec_signing_config.
        assert!(
            result.contains("dnssec-policy \"global-policy\""),
            "should fall back to global DNSSEC config when instance config has no dnssec block, got: {result}"
        );
    }

    #[test]
    fn test_dnssec_policies_with_nsec3() {
        // DNSSEC signing enabled with NSEC3
        let config = Bind9Config {
            rate_limit: None,
            recursion: Some(false),
            allow_query: None,
            allow_transfer: None,
            dnssec: Some(DNSSECConfig {
                validation: Some(true),
                signing: Some(crate::crd::DNSSECSigningConfig {
                    enabled: true,
                    policy: None,
                    algorithm: None,
                    ksk_lifetime: None,
                    zsk_lifetime: None,
                    nsec3: Some(true),
                    nsec3_salt: None,
                    nsec3_iterations: Some(5),
                    keys_from: None,
                    auto_generate: None,
                    export_to_secret: None,
                }),
            }),
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        };
        let result =
            generate_dnssec_policies(Some(&config), None).expect("valid DNSSEC config must render");

        // Verify NSEC3 configuration
        assert!(
            result.contains("nsec3param"),
            "Should use NSEC3 when enabled"
        );
        assert!(
            result.contains("iterations 5"),
            "Should use custom NSEC3 iterations"
        );
        assert!(result.contains("optout no"), "Should have optout disabled");
        assert!(
            result.contains("salt-length 16"),
            "Should use default salt length"
        );
    }

    #[test]
    fn test_dnssec_policies_instance_overrides_global() {
        // Global config with DNSSEC signing
        let global_config = Bind9Config {
            rate_limit: None,
            recursion: Some(false),
            allow_query: None,
            allow_transfer: None,
            dnssec: Some(DNSSECConfig {
                validation: Some(true),
                signing: Some(crate::crd::DNSSECSigningConfig {
                    enabled: true,
                    policy: Some("global-policy".to_string()),
                    algorithm: Some("ECDSAP256SHA256".to_string()),
                    ksk_lifetime: None,
                    zsk_lifetime: None,
                    nsec3: None,
                    nsec3_salt: None,
                    nsec3_iterations: None,
                    keys_from: None,
                    auto_generate: None,
                    export_to_secret: None,
                }),
            }),
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        };

        // Instance config overrides with different policy
        let instance_config = Bind9Config {
            rate_limit: None,
            recursion: Some(false),
            allow_query: None,
            allow_transfer: None,
            dnssec: Some(DNSSECConfig {
                validation: Some(true),
                signing: Some(crate::crd::DNSSECSigningConfig {
                    enabled: true,
                    policy: Some("instance-policy".to_string()),
                    algorithm: Some("ECDSAP384SHA384".to_string()),
                    ksk_lifetime: None,
                    zsk_lifetime: None,
                    nsec3: None,
                    nsec3_salt: None,
                    nsec3_iterations: None,
                    keys_from: None,
                    auto_generate: None,
                    export_to_secret: None,
                }),
            }),
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        };

        let result = generate_dnssec_policies(Some(&global_config), Some(&instance_config))
            .expect("valid DNSSEC config must render");

        // Verify instance config takes precedence
        assert!(
            result.contains("dnssec-policy \"instance-policy\""),
            "Should use instance policy name, not global"
        );
        assert!(
            result.contains("algorithm ECDSAP384SHA384"),
            "Should use instance algorithm, not global"
        );
        assert!(
            !result.contains("global-policy"),
            "Should not contain global policy name"
        );
        assert!(
            !result.contains("ECDSAP256SHA256"),
            "Should not contain global algorithm"
        );
    }

    // DNSSEC Key Volume Configuration Tests

    #[test]
    fn test_dnssec_key_volumes_disabled() {
        use crate::bind9_resources::build_dnssec_key_volumes;

        // No DNSSEC config
        let (volumes, volume_mounts) = build_dnssec_key_volumes(None, None);
        assert!(
            volumes.is_empty(),
            "Should return empty volumes when DNSSEC signing is disabled"
        );
        assert!(
            volume_mounts.is_empty(),
            "Should return empty volume mounts when DNSSEC signing is disabled"
        );

        // DNSSEC signing explicitly disabled
        let config = Bind9Config {
            rate_limit: None,
            recursion: Some(false),
            allow_query: None,
            allow_transfer: None,
            dnssec: Some(DNSSECConfig {
                validation: Some(true),
                signing: Some(crate::crd::DNSSECSigningConfig {
                    enabled: false,
                    policy: None,
                    algorithm: None,
                    ksk_lifetime: None,
                    zsk_lifetime: None,
                    nsec3: None,
                    nsec3_salt: None,
                    nsec3_iterations: None,
                    keys_from: None,
                    auto_generate: None,
                    export_to_secret: None,
                }),
            }),
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        };

        let (volumes, volume_mounts) = build_dnssec_key_volumes(Some(&config), None);
        assert!(
            volumes.is_empty(),
            "Should return empty volumes when signing is explicitly disabled"
        );
        assert!(
            volume_mounts.is_empty(),
            "Should return empty volume mounts when signing is explicitly disabled"
        );
    }

    #[test]
    fn test_dnssec_key_volumes_user_supplied_secret() {
        use crate::bind9_resources::build_dnssec_key_volumes;

        // DNSSEC signing with user-supplied Secret
        let config = Bind9Config {
            rate_limit: None,
            recursion: Some(false),
            allow_query: None,
            allow_transfer: None,
            dnssec: Some(DNSSECConfig {
                validation: Some(true),
                signing: Some(crate::crd::DNSSECSigningConfig {
                    enabled: true,
                    policy: None,
                    algorithm: None,
                    ksk_lifetime: None,
                    zsk_lifetime: None,
                    nsec3: None,
                    nsec3_salt: None,
                    nsec3_iterations: None,
                    keys_from: Some(crate::crd::DNSSECKeySource {
                        secret_ref: Some(crate::crd::SecretReference {
                            name: "my-dnssec-keys".to_string(),
                            namespace: None,
                        }),
                        persistent_volume: None,
                    }),
                    auto_generate: None,
                    export_to_secret: None,
                }),
            }),
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        };

        let (volumes, volume_mounts) = build_dnssec_key_volumes(Some(&config), None);

        // ADR-0012: the Secret is a read-only source for the init container;
        // named gets a writable emptyDir copy at the key directory.
        assert_eq!(volumes.len(), 2, "key directory + Secret source");
        let keys = volumes
            .iter()
            .find(|v| v.name == "dnssec-keys")
            .expect("writable key directory volume");
        assert_eq!(
            keys.empty_dir.as_ref().and_then(|e| e.medium.as_deref()),
            Some("Memory"),
            "writable, and the private key copies stay off the node's disk"
        );
        assert!(keys.secret.is_none(), "named must not see the Secret");

        let source = volumes
            .iter()
            .find(|v| v.name == "dnssec-keys-source")
            .expect("Secret source volume");
        let secret = source.secret.as_ref().expect("source is the Secret");
        assert_eq!(secret.secret_name, Some("my-dnssec-keys".to_string()));
        assert_eq!(
            secret.default_mode,
            Some(0o440),
            "readable by the bind group (fsGroup), nobody else"
        );

        // named mounts only the writable copy, never the Secret.
        assert_eq!(volume_mounts.len(), 1);
        let mount = &volume_mounts[0];
        assert_eq!(mount.name, "dnssec-keys");
        assert_eq!(mount.mount_path, "/var/cache/bind/keys");
        assert_ne!(mount.read_only, Some(true));
    }

    fn shared_keys_config(ksk: Option<&str>, zsk: Option<&str>) -> Bind9Config {
        Bind9Config {
            rate_limit: None,
            recursion: Some(false),
            allow_query: None,
            allow_transfer: None,
            dnssec: Some(DNSSECConfig {
                validation: Some(true),
                signing: Some(crate::crd::DNSSECSigningConfig {
                    enabled: true,
                    policy: Some("core-dns".into()),
                    algorithm: None,
                    ksk_lifetime: ksk.map(str::to_string),
                    zsk_lifetime: zsk.map(str::to_string),
                    nsec3: None,
                    nsec3_salt: None,
                    nsec3_iterations: None,
                    keys_from: Some(crate::crd::DNSSECKeySource {
                        secret_ref: Some(crate::crd::SecretReference {
                            name: "bindy-dnssec-keys".to_string(),
                            namespace: None,
                        }),
                        persistent_volume: None,
                    }),
                    auto_generate: None,
                    export_to_secret: None,
                }),
            }),
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        }
    }

    #[test]
    fn test_dnssec_keys_init_container_only_for_secret_ref() {
        use crate::bind9_resources::build_dnssec_keys_init_container;

        assert!(build_dnssec_keys_init_container(None, None, "img", "IfNotPresent").is_none());

        let mut generated = shared_keys_config(None, None);
        if let Some(signing) = generated.dnssec.as_mut().and_then(|d| d.signing.as_mut()) {
            signing.keys_from = None;
        }
        assert!(
            build_dnssec_keys_init_container(Some(&generated), None, "img", "IfNotPresent")
                .is_none(),
            "auto-generated keys need no copy"
        );
    }

    #[test]
    fn test_dnssec_keys_init_container_copies_secret_into_key_directory() {
        use crate::bind9_resources::build_dnssec_keys_init_container;

        let config = shared_keys_config(None, None);
        let init = build_dnssec_keys_init_container(
            Some(&config),
            None,
            "internetsystemsconsortium/bind9:9.18",
            "Always",
        )
        .expect("secretRef needs the init container");

        assert_eq!(init.name, "dnssec-keys-init");
        assert_eq!(
            init.image.as_deref(),
            Some("internetsystemsconsortium/bind9:9.18")
        );
        assert_eq!(init.image_pull_policy.as_deref(), Some("Always"));

        let mounts = init.volume_mounts.as_ref().expect("mounts");
        let source = mounts
            .iter()
            .find(|m| m.name == "dnssec-keys-source")
            .expect("Secret source mount");
        assert_eq!(source.read_only, Some(true));
        let keys = mounts
            .iter()
            .find(|m| m.name == "dnssec-keys")
            .expect("key directory mount");
        assert_eq!(keys.mount_path, "/var/cache/bind/keys");

        // Source and destination are passed as $1 and $2 of the script.
        let args = init.args.as_ref().expect("script args");
        assert!(args.contains(&source.mount_path));
        assert!(args.contains(&keys.mount_path));

        let sc = init.security_context.as_ref().expect("security context");
        assert_eq!(sc.run_as_non_root, Some(true));
        assert_eq!(sc.allow_privilege_escalation, Some(false));
        assert_eq!(sc.read_only_root_filesystem, Some(true));
        assert_eq!(
            sc.capabilities.as_ref().and_then(|c| c.drop.clone()),
            Some(vec!["ALL".to_string()])
        );
    }

    /// Run the init script for real against two temp directories, the way the
    /// init container does: `sh -c SCRIPT sh SRC DST`.
    fn run_init_script(src: &std::path::Path, dst: &std::path::Path) -> std::process::Output {
        use crate::bind9_resources::DNSSEC_KEYS_INIT_SCRIPT;
        std::process::Command::new("sh")
            .arg("-c")
            .arg(DNSSEC_KEYS_INIT_SCRIPT)
            .arg("sh")
            .arg(src)
            .arg(dst)
            .output()
            .expect("sh runs")
    }

    #[test]
    fn test_dnssec_keys_init_script_restores_bind_key_names() {
        let src = tempfile::tempdir().expect("tempdir");
        let dst = tempfile::tempdir().expect("tempdir");
        for name in [
            "Kexample.com._013_12345.key",
            "Kexample.com._013_12345.private",
            "Kexample.com._013_00042.state",
            "K_tcp.example.com._008_54321.key",
            "README",
        ] {
            std::fs::write(src.path().join(name), name).expect("write key");
        }

        let out = run_init_script(src.path(), dst.path());
        assert!(out.status.success(), "{out:?}");

        let mut copied: Vec<String> = std::fs::read_dir(dst.path())
            .expect("read dst")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        copied.sort();
        assert_eq!(
            copied,
            vec![
                "K_tcp.example.com.+008+54321.key",
                "Kexample.com.+013+00042.state",
                "Kexample.com.+013+12345.key",
                "Kexample.com.+013+12345.private",
            ],
            "every key file renamed, README skipped"
        );
        let body = std::fs::read_to_string(dst.path().join("Kexample.com.+013+12345.private"))
            .expect("read copy");
        assert_eq!(body, "Kexample.com._013_12345.private");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dst.path().join("Kexample.com.+013+12345.private"))
                .expect("stat")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "private key is owner-only");
        }
    }

    #[test]
    fn test_dnssec_keys_init_script_fails_without_keys() {
        let src = tempfile::tempdir().expect("tempdir");
        let dst = tempfile::tempdir().expect("tempdir");
        std::fs::write(src.path().join("README"), "not a key").expect("write");

        let out = run_init_script(src.path(), dst.path());
        assert!(
            !out.status.success(),
            "no key file must fail the pod, or named would generate its own"
        );
    }

    #[test]
    fn test_shared_keys_refuse_rolling_lifetimes() {
        for (ksk, zsk) in [
            (None, None),
            (Some("unlimited"), None),
            (Some("unlimited"), Some("unlimited")),
        ] {
            let config = shared_keys_config(ksk, zsk);
            let policy = generate_dnssec_policies(Some(&config), None)
                .unwrap_or_else(|e| panic!("{ksk:?}/{zsk:?} must render: {e}"));
            assert!(policy.contains("ksk lifetime unlimited"), "{policy}");
            assert!(policy.contains("zsk lifetime unlimited"), "{policy}");
        }

        for (ksk, zsk) in [(Some("365d"), None), (None, Some("90d"))] {
            let config = shared_keys_config(ksk, zsk);
            let err = generate_dnssec_policies(Some(&config), None)
                .expect_err("a rolling lifetime on shared keys must be refused");
            assert!(err.to_string().contains("unlimited"), "{err}");
        }
    }

    #[test]
    fn test_deployment_with_shared_keys_runs_the_init_container_first() {
        let mut instance = create_test_instance("shared-keys");
        instance.spec.config = Some(shared_keys_config(None, None));
        let deployment = build_deployment("shared-keys", "test-ns", &instance, None, None, "rndc")
            .expect("build_deployment");
        let pod = deployment
            .spec
            .as_ref()
            .and_then(|s| s.template.spec.as_ref())
            .expect("pod spec");

        let init = pod.init_containers.as_ref().expect("init containers");
        assert_eq!(init.len(), 1);
        assert_eq!(init[0].name, "dnssec-keys-init");
        let bind9 = pod
            .containers
            .iter()
            .find(|c| c.name == "bind9")
            .expect("bind9");
        assert_eq!(init[0].image, bind9.image, "same image as named");
        assert!(
            pod.volumes
                .as_ref()
                .is_some_and(|v| v.iter().any(|v| v.name == "dnssec-keys-source")),
            "the Secret volume is in the pod"
        );
        assert!(
            !bind9
                .volume_mounts
                .as_ref()
                .is_some_and(|m| m.iter().any(|m| m.name == "dnssec-keys-source")),
            "named never mounts the Secret"
        );

        let plain = build_deployment(
            "plain",
            "test-ns",
            &create_test_instance("plain"),
            None,
            None,
            "rndc",
        )
        .expect("build_deployment");
        assert!(plain
            .spec
            .as_ref()
            .and_then(|s| s.template.spec.as_ref())
            .and_then(|p| p.init_containers.as_ref())
            .is_none_or(Vec::is_empty));
    }

    #[test]
    fn test_dnssec_key_volumes_auto_generated() {
        use crate::bind9_resources::build_dnssec_key_volumes;

        // DNSSEC signing with auto-generated keys
        let config = Bind9Config {
            rate_limit: None,
            recursion: Some(false),
            allow_query: None,
            allow_transfer: None,
            dnssec: Some(DNSSECConfig {
                validation: Some(true),
                signing: Some(crate::crd::DNSSECSigningConfig {
                    enabled: true,
                    policy: None,
                    algorithm: None,
                    ksk_lifetime: None,
                    zsk_lifetime: None,
                    nsec3: None,
                    nsec3_salt: None,
                    nsec3_iterations: None,
                    keys_from: None, // No explicit source, triggers auto-generate
                    auto_generate: Some(true),
                    export_to_secret: Some(true),
                }),
            }),
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        };

        let (volumes, volume_mounts) = build_dnssec_key_volumes(Some(&config), None);

        assert_eq!(
            volumes.len(),
            1,
            "Should have 1 volume for auto-generated keys"
        );
        assert_eq!(
            volume_mounts.len(),
            1,
            "Should have 1 volume mount for auto-generated keys"
        );

        // Verify volume configuration
        let volume = &volumes[0];
        assert_eq!(volume.name, "dnssec-keys");
        assert!(
            volume.empty_dir.is_some(),
            "Volume should be emptyDir for auto-generation"
        );
        assert!(
            volume.secret.is_none(),
            "Volume should not be backed by Secret"
        );

        // Verify volume mount configuration
        let mount = &volume_mounts[0];
        assert_eq!(mount.name, "dnssec-keys");
        assert_eq!(mount.mount_path, "/var/cache/bind/keys");
    }

    #[test]
    fn test_dnssec_key_volumes_auto_generate_default() {
        use crate::bind9_resources::build_dnssec_key_volumes;

        // DNSSEC signing enabled with minimal config - should default to auto-generate
        let config = Bind9Config {
            rate_limit: None,
            recursion: Some(false),
            allow_query: None,
            allow_transfer: None,
            dnssec: Some(DNSSECConfig {
                validation: Some(true),
                signing: Some(crate::crd::DNSSECSigningConfig {
                    enabled: true,
                    policy: None,
                    algorithm: None,
                    ksk_lifetime: None,
                    zsk_lifetime: None,
                    nsec3: None,
                    nsec3_salt: None,
                    nsec3_iterations: None,
                    keys_from: None,        // Default: auto-generate
                    auto_generate: None,    // Default: true
                    export_to_secret: None, // Default: true
                }),
            }),
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        };

        let (volumes, volume_mounts) = build_dnssec_key_volumes(Some(&config), None);

        assert_eq!(
            volumes.len(),
            1,
            "Should have 1 volume with default auto-generate"
        );
        assert_eq!(
            volume_mounts.len(),
            1,
            "Should have 1 volume mount with default auto-generate"
        );

        // Verify it uses emptyDir (auto-generate pattern)
        let volume = &volumes[0];
        assert!(volume.empty_dir.is_some(), "Should use emptyDir by default");
    }

    #[test]
    fn test_dnssec_key_volumes_instance_overrides_global() {
        use crate::bind9_resources::build_dnssec_key_volumes;

        // Global config with auto-generate
        let global_config = Bind9Config {
            rate_limit: None,
            recursion: Some(false),
            allow_query: None,
            allow_transfer: None,
            dnssec: Some(DNSSECConfig {
                validation: Some(true),
                signing: Some(crate::crd::DNSSECSigningConfig {
                    enabled: true,
                    policy: None,
                    algorithm: None,
                    ksk_lifetime: None,
                    zsk_lifetime: None,
                    nsec3: None,
                    nsec3_salt: None,
                    nsec3_iterations: None,
                    keys_from: None, // Auto-generate
                    auto_generate: Some(true),
                    export_to_secret: None,
                }),
            }),
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        };

        // Instance config with user-supplied Secret (overrides global)
        let instance_config = Bind9Config {
            rate_limit: None,
            recursion: Some(false),
            allow_query: None,
            allow_transfer: None,
            dnssec: Some(DNSSECConfig {
                validation: Some(true),
                signing: Some(crate::crd::DNSSECSigningConfig {
                    enabled: true,
                    policy: None,
                    algorithm: None,
                    ksk_lifetime: None,
                    zsk_lifetime: None,
                    nsec3: None,
                    nsec3_salt: None,
                    nsec3_iterations: None,
                    keys_from: Some(crate::crd::DNSSECKeySource {
                        secret_ref: Some(crate::crd::SecretReference {
                            name: "instance-keys".to_string(),
                            namespace: None,
                        }),
                        persistent_volume: None,
                    }),
                    auto_generate: None,
                    export_to_secret: None,
                }),
            }),
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        };

        let (volumes, _volume_mounts) =
            build_dnssec_key_volumes(Some(&global_config), Some(&instance_config));

        // Should use instance config (Secret source + key dir), not global
        assert_eq!(volumes.len(), 2);
        let volume = volumes
            .iter()
            .find(|v| v.name == "dnssec-keys-source")
            .expect("Secret source from instance config");
        let secret = volume.secret.as_ref().unwrap();
        assert_eq!(secret.secret_name, Some("instance-keys".to_string()));
    }

    // ==================================================================
    // Pod placement / topology spreading
    // ==================================================================

    fn cluster_with_primaries(primaries: i32) -> crate::crd::Bind9Cluster {
        crate::crd::Bind9Cluster::new(
            "my-dns",
            crate::crd::Bind9ClusterSpec {
                common: crate::crd::Bind9ClusterCommonSpec {
                    version: Some("9.18".into()),
                    primary: Some(crate::crd::PrimaryConfig {
                        replicas: Some(primaries),
                        ..Default::default()
                    }),
                    secondary: None,
                    image: None,
                    config_map_refs: None,
                    global: None,
                    rndc_secret_refs: None,
                    acls: None,
                    volumes: None,
                    volume_mounts: None,
                },
            },
        )
    }

    /// A cluster-managed instance: one replica, owned by `my-dns`.
    fn managed_instance(name: &str) -> Bind9Instance {
        let mut instance = create_test_instance(name);
        instance.spec.cluster_ref = "my-dns".into();
        instance.spec.replicas = Some(1);
        instance
    }

    fn pod_spec_of(
        deployment: &k8s_openapi::api::apps::v1::Deployment,
    ) -> &k8s_openapi::api::core::v1::PodSpec {
        deployment
            .spec
            .as_ref()
            .unwrap()
            .template
            .spec
            .as_ref()
            .unwrap()
    }

    #[test]
    fn test_deployment_selector_excludes_the_cluster_label() {
        // REGRESSION GUARD. `spec.selector` is immutable in Kubernetes: once a
        // Deployment exists, any change is rejected with "field is immutable"
        // and the operator wedges. The cluster label was added for topology
        // spreading and must live on the Pod template ONLY.
        let instance = managed_instance("my-dns-primary-0");
        let deployment = build_deployment(
            "my-dns-primary-0",
            "dns",
            &instance,
            None,
            None,
            "test-rndc-key",
        )
        .expect("build_deployment");

        let selector = deployment
            .spec
            .as_ref()
            .unwrap()
            .selector
            .match_labels
            .as_ref()
            .unwrap();
        assert!(
            !selector.contains_key("bindy.firestoned.io/cluster"),
            "adding a label to spec.selector is a breaking change for every existing Deployment"
        );

        let pod_labels = deployment
            .spec
            .as_ref()
            .unwrap()
            .template
            .metadata
            .as_ref()
            .unwrap()
            .labels
            .as_ref()
            .unwrap();
        assert_eq!(
            pod_labels
                .get("bindy.firestoned.io/cluster")
                .map(String::as_str),
            Some("my-dns")
        );

        // Kubernetes requires the selector to still match the template.
        for (key, value) in selector {
            assert_eq!(
                pod_labels.get(key),
                Some(value),
                "selector key {key} must still match the Pod template"
            );
        }
    }

    #[test]
    fn test_pod_labels_carry_role_derived_from_spec() {
        // Cluster-managed instances get the role label from their CR metadata,
        // but a hand-written Bind9Instance may carry no labels at all. The Pod
        // label is derived from spec.role so Role-scoped spreading works either
        // way.
        let instance = managed_instance("my-dns-primary-0");
        assert!(instance.metadata.labels.is_none());

        let labels =
            crate::bind9_resources::build_pod_labels_from_instance("my-dns-primary-0", &instance);
        assert_eq!(
            labels.get("bindy.firestoned.io/role").map(String::as_str),
            Some("primary")
        );
    }

    #[test]
    fn test_pod_labels_are_a_superset_of_selector_labels() {
        // Two invariants depend on this:
        //   1. Kubernetes requires spec.selector to match the Pod template, so
        //      the template may add labels but never drop one.
        //   2. The reconcile short-circuit in reconcilers/bind9instance/mod.rs
        //      uses "Pod template is missing an operator-managed label" as its
        //      upgrade signal, which only works if pod labels ⊇ selector labels.
        for name in ["my-dns-primary-0", "solo"] {
            let mut instance = create_test_instance(name);
            if name == "solo" {
                instance.spec.cluster_ref = String::new();
            }
            let selector = build_labels_from_instance(name, &instance);
            let pod = crate::bind9_resources::build_pod_labels_from_instance(name, &instance);

            for (key, value) in &selector {
                assert_eq!(
                    pod.get(key),
                    Some(value),
                    "pod labels dropped selector key {key} for {name}"
                );
            }
            assert!(pod.len() >= selector.len());
        }
    }

    #[test]
    fn test_standalone_instance_pod_labels_have_no_cluster_label() {
        let mut instance = create_test_instance("solo");
        instance.spec.cluster_ref = String::new();
        let labels = crate::bind9_resources::build_pod_labels_from_instance("solo", &instance);
        assert!(!labels.contains_key("bindy.firestoned.io/cluster"));
    }

    #[test]
    fn test_deployment_spreads_multi_primary_cluster_by_default() {
        let instance = managed_instance("my-dns-primary-0");
        let cluster = cluster_with_primaries(3);
        let deployment = build_deployment(
            "my-dns-primary-0",
            "dns",
            &instance,
            Some(&cluster),
            None,
            "test-rndc-key",
        )
        .expect("build_deployment");

        let constraints = pod_spec_of(&deployment)
            .topology_spread_constraints
            .as_ref()
            .expect("a 3-primary cluster gets a default zone spread");
        assert_eq!(constraints.len(), 1);
        assert_eq!(constraints[0].topology_key, "topology.kubernetes.io/zone");
        assert_eq!(constraints[0].when_unsatisfiable, "ScheduleAnyway");

        let match_labels = constraints[0]
            .label_selector
            .as_ref()
            .unwrap()
            .match_labels
            .as_ref()
            .unwrap();
        assert_eq!(
            match_labels
                .get("bindy.firestoned.io/cluster")
                .map(String::as_str),
            Some("my-dns")
        );
        assert_eq!(
            match_labels
                .get("bindy.firestoned.io/role")
                .map(String::as_str),
            Some("primary")
        );
    }

    #[test]
    fn test_deployment_has_no_spread_for_single_primary_cluster() {
        let instance = managed_instance("my-dns-primary-0");
        let cluster = cluster_with_primaries(1);
        let deployment = build_deployment(
            "my-dns-primary-0",
            "dns",
            &instance,
            Some(&cluster),
            None,
            "test-rndc-key",
        )
        .expect("build_deployment");
        assert!(pod_spec_of(&deployment)
            .topology_spread_constraints
            .is_none());
    }

    #[test]
    fn test_deployment_applies_role_level_placement() {
        let instance = managed_instance("my-dns-primary-0");
        let mut cluster = cluster_with_primaries(3);
        cluster.spec.common.primary.as_mut().unwrap().placement =
            Some(crate::crd::PlacementConfig {
                spread: Some(vec![crate::crd::SpreadRule {
                    topology_key: "failure-domain.acme.io/rack".into(),
                    max_skew: Some(1),
                    when_unsatisfiable: Some(crate::crd::WhenUnsatisfiable::DoNotSchedule),
                    scope: None,
                    min_domains: None,
                    node_affinity_policy: None,
                    node_taints_policy: None,
                }]),
            });

        let deployment = build_deployment(
            "my-dns-primary-0",
            "dns",
            &instance,
            Some(&cluster),
            None,
            "test-rndc-key",
        )
        .expect("build_deployment");
        let pod = pod_spec_of(&deployment);

        let constraints = pod.topology_spread_constraints.as_ref().unwrap();
        assert_eq!(constraints.len(), 1);
        assert_eq!(constraints[0].topology_key, "failure-domain.acme.io/rack");
        assert_eq!(constraints[0].when_unsatisfiable, "DoNotSchedule");
    }

    #[test]
    fn test_instance_placement_overrides_role_placement() {
        let mut instance = managed_instance("my-dns-primary-0");
        instance.spec.placement = Some(crate::crd::PlacementConfig {
            spread: Some(vec![]),
        });

        let mut cluster = cluster_with_primaries(3);
        cluster.spec.common.primary.as_mut().unwrap().placement =
            Some(crate::crd::PlacementConfig {
                spread: Some(vec![crate::crd::SpreadRule {
                    topology_key: "topology.kubernetes.io/zone".into(),
                    max_skew: None,
                    when_unsatisfiable: None,
                    scope: None,
                    min_domains: None,
                    node_affinity_policy: None,
                    node_taints_policy: None,
                }]),
            });

        let deployment = build_deployment(
            "my-dns-primary-0",
            "dns",
            &instance,
            Some(&cluster),
            None,
            "test-rndc-key",
        )
        .expect("build_deployment");
        assert!(
            pod_spec_of(&deployment)
                .topology_spread_constraints
                .is_none(),
            "instance-level `spread: []` must win outright over the role block"
        );
    }

    #[test]
    fn test_standalone_multi_replica_instance_spreads_its_own_pods() {
        let mut instance = create_test_instance("solo");
        instance.spec.cluster_ref = String::new();
        instance.spec.replicas = Some(3);

        let deployment = build_deployment("solo", "dns", &instance, None, None, "test-rndc-key")
            .expect("build_deployment");
        let constraints = pod_spec_of(&deployment)
            .topology_spread_constraints
            .as_ref()
            .unwrap();

        let match_labels = constraints[0]
            .label_selector
            .as_ref()
            .unwrap()
            .match_labels
            .as_ref()
            .unwrap();
        assert_eq!(
            match_labels
                .get("app.kubernetes.io/instance")
                .map(String::as_str),
            Some("solo"),
            "a standalone Deployment owns every Pod in its own set"
        );
        assert!(!match_labels.contains_key("bindy.firestoned.io/cluster"));
    }

    // --- P2-5: runtime whitelist on DNSSEC signing parameters ---
    //
    // `policy` / `algorithm` / `kskLifetime` / `zskLifetime` are interpolated
    // UNQUOTED into the BIND9 `dnssec-policy { ... }` block. The CRD schema and
    // ValidatingAdmissionPolicy 09 both enforce a grammar, but those are the only
    // two layers — a stale CRD or an uninstalled policy leaves named.conf
    // injectable. These tests pin the third, runtime layer, using the SAME
    // grammar as the other two so all three agree.

    /// Build a signing config with the four interpolated fields set.
    /// BIND reserves `default`, `insecure` and `none` for its built-in
    /// policies; a `dnssec-policy "default" { ... }` block makes named refuse
    /// to load its configuration at all, taking every server down.
    #[test]
    fn test_dnssec_policy_rejects_bind_builtin_policy_names() {
        for reserved in ["default", "insecure", "none", "Default", "NONE"] {
            let config = dnssec_signing_config(Some(reserved), None, None, None);
            let err = generate_dnssec_policies(Some(&config), None)
                .expect_err(&format!("{reserved:?} must be refused"));
            assert!(
                err.to_string().contains("built-in"),
                "error for {reserved:?} should say the name is a BIND built-in, got: {err}"
            );
        }
    }

    #[test]
    fn test_dnssec_policy_accepts_a_custom_policy_name() {
        let config = dnssec_signing_config(Some("core-dns"), None, None, None);
        let rendered =
            generate_dnssec_policies(Some(&config), None).expect("a custom name must render");
        assert!(
            rendered.contains("dnssec-policy \"core-dns\""),
            "got: {rendered}"
        );
    }

    /// A zone with no `dnssecPolicy` inherits the cluster's signing policy:
    /// the docs promise it, and without it no zone is ever signed.
    #[test]
    fn test_zone_dnssec_policy_inherits_cluster_signing_policy() {
        use crate::bind9_resources::resolve_zone_dnssec_policy;

        let named = dnssec_signing_config(Some("core-dns"), None, None, None);
        assert_eq!(
            resolve_zone_dnssec_policy(None, Some(&named), None).as_deref(),
            Some("core-dns")
        );
        // Signing on with no policy name: the zone uses bindy's default name.
        let unnamed = dnssec_signing_config(None, None, None, None);
        assert_eq!(
            resolve_zone_dnssec_policy(None, Some(&unnamed), None).as_deref(),
            Some("bindy")
        );
        // An instance override wins over the cluster.
        let instance = dnssec_signing_config(Some("strict"), None, None, None);
        assert_eq!(
            resolve_zone_dnssec_policy(None, Some(&named), Some(&instance)).as_deref(),
            Some("strict")
        );
    }

    #[test]
    fn test_zone_dnssec_policy_explicit_value_wins() {
        use crate::bind9_resources::resolve_zone_dnssec_policy;

        let named = dnssec_signing_config(Some("core-dns"), None, None, None);
        // Including BIND's built-ins, which a zone may legitimately name to
        // unsign itself (bindcar's ADR-0001 transitions).
        for explicit in ["other", "insecure", "none"] {
            assert_eq!(
                resolve_zone_dnssec_policy(Some(explicit), Some(&named), None).as_deref(),
                Some(explicit)
            );
        }
    }

    #[test]
    fn test_zone_dnssec_policy_none_without_signing() {
        use crate::bind9_resources::resolve_zone_dnssec_policy;

        assert_eq!(resolve_zone_dnssec_policy(None, None, None), None);
        let mut disabled = dnssec_signing_config(Some("core-dns"), None, None, None);
        if let Some(signing) = disabled.dnssec.as_mut().and_then(|d| d.signing.as_mut()) {
            signing.enabled = false;
        }
        assert_eq!(
            resolve_zone_dnssec_policy(None, Some(&disabled), None),
            None
        );
    }

    fn dnssec_signing_config(
        policy: Option<&str>,
        algorithm: Option<&str>,
        ksk: Option<&str>,
        zsk: Option<&str>,
    ) -> Bind9Config {
        Bind9Config {
            rate_limit: None,
            recursion: Some(false),
            allow_query: None,
            allow_transfer: None,
            dnssec: Some(DNSSECConfig {
                validation: Some(true),
                signing: Some(crate::crd::DNSSECSigningConfig {
                    enabled: true,
                    policy: policy.map(str::to_string),
                    algorithm: algorithm.map(str::to_string),
                    ksk_lifetime: ksk.map(str::to_string),
                    zsk_lifetime: zsk.map(str::to_string),
                    nsec3: Some(false),
                    nsec3_salt: None,
                    nsec3_iterations: None,
                    keys_from: None,
                    auto_generate: None,
                    export_to_secret: None,
                }),
            }),
            forwarders: None,
            listen_on: None,
            listen_on_v6: None,
            rndc_secret_ref: None,
            bindcar_config: None,
        }
    }

    #[test]
    fn test_generate_dnssec_policies_accepts_valid_params() {
        let config = dnssec_signing_config(
            Some("high-security"),
            Some("ECDSAP384SHA384"),
            Some("365d"),
            Some("90d"),
        );
        let result = generate_dnssec_policies(Some(&config), None)
            .expect("valid DNSSEC signing parameters must be accepted");
        assert!(result.contains("dnssec-policy \"high-security\""));
        assert!(result.contains("algorithm ECDSAP384SHA384"));
    }

    #[test]
    fn test_generate_dnssec_policies_defaults_are_valid() {
        // All four unset -> the built-in defaults must themselves pass the whitelist.
        let config = dnssec_signing_config(None, None, None, None);
        let result = generate_dnssec_policies(Some(&config), None)
            .expect("built-in DNSSEC defaults must pass their own whitelist");
        assert!(result.contains("dnssec-policy \"bindy\""));
        assert!(result.contains("algorithm ECDSAP256SHA256"));
    }

    #[test]
    fn test_generate_dnssec_policies_rejects_policy_name_injection() {
        // Closing the block and appending a directive is the canonical escape.
        let config = dnssec_signing_config(
            Some("evil\"; }; zone \"attacker.com\" { type master; file \"/etc/passwd\"; };"),
            None,
            None,
            None,
        );
        let err = generate_dnssec_policies(Some(&config), None)
            .expect_err("policy name with named.conf metacharacters must be rejected");
        assert!(
            err.to_string().contains("dnssec policy name"),
            "error should name the offending field, got: {err}"
        );
    }

    #[test]
    fn test_generate_dnssec_policies_rejects_algorithm_injection() {
        let config = dnssec_signing_config(None, Some("ECDSAP256SHA256; };"), None, None);
        let err = generate_dnssec_policies(Some(&config), None)
            .expect_err("algorithm with metacharacters must be rejected");
        assert!(
            err.to_string().contains("dnssec algorithm"),
            "error should name the offending field, got: {err}"
        );
    }

    #[test]
    fn test_generate_dnssec_policies_rejects_ksk_lifetime_injection() {
        let config = dnssec_signing_config(None, None, Some("365d; };"), None);
        let err = generate_dnssec_policies(Some(&config), None)
            .expect_err("ksk lifetime with metacharacters must be rejected");
        assert!(
            err.to_string().contains("dnssec ksk lifetime"),
            "got: {err}"
        );
    }

    #[test]
    fn test_generate_dnssec_policies_rejects_zsk_lifetime_injection() {
        let config = dnssec_signing_config(None, None, None, Some("90d\n    key-directory \"/\";"));
        let err = generate_dnssec_policies(Some(&config), None)
            .expect_err("zsk lifetime with metacharacters must be rejected");
        assert!(
            err.to_string().contains("dnssec zsk lifetime"),
            "got: {err}"
        );
    }

    #[test]
    fn test_generate_dnssec_policies_rejects_overlong_and_empty_values() {
        // Empty string is not a valid identifier (pattern requires >= 1 char).
        let empty = dnssec_signing_config(Some(""), None, None, None);
        assert!(generate_dnssec_policies(Some(&empty), None).is_err());

        // 33 chars exceeds the 32-char token cap for algorithm.
        let long_algo = "A".repeat(33);
        let overlong = dnssec_signing_config(None, Some(&long_algo), None, None);
        assert!(generate_dnssec_policies(Some(&overlong), None).is_err());

        // A leading '-' is rejected by the identifier grammar.
        let leading_dash = dnssec_signing_config(Some("-nope"), None, None, None);
        assert!(generate_dnssec_policies(Some(&leading_dash), None).is_err());
    }

    #[test]
    fn test_generate_dnssec_policies_disabled_returns_empty_ok() {
        // Signing not enabled anywhere -> Ok(empty), never an error.
        let result = generate_dnssec_policies(None, None)
            .expect("absent DNSSEC config must not be an error");
        assert!(result.is_empty());
    }

    // ---------------------------------------------------------------------------
    // bindcar TLS transport (ADR-0004)
    // ---------------------------------------------------------------------------

    fn tls_config(enabled: bool) -> crate::crd::BindcarTlsConfig {
        crate::crd::BindcarTlsConfig {
            enabled: Some(enabled),
            secret_name: Some("bindcar-tls".into()),
            ca_bundle: Some(crate::crd::CaBundleSource {
                config_map_ref: Some(crate::crd::CaBundleKeyRef {
                    name: "bindcar-ca".into(),
                    key: None,
                }),
                secret_ref: None,
            }),
            server_name: None,
            reload_interval_seconds: None,
        }
    }

    fn bindcar_config_with_tls(
        tls: Option<crate::crd::BindcarTlsConfig>,
    ) -> crate::crd::BindcarConfig {
        crate::crd::BindcarConfig {
            image: None,
            image_pull_policy: None,
            resources: None,
            port: None,
            service_spec: None,
            log_level: None,
            env_vars: None,
            tls,
        }
    }

    /// Every variable that changes the sidecar's authentication, where it
    /// listens, or where it sends RNDC and DNS UPDATE traffic is operator-owned.
    /// A tenant entry of the same name is dropped, so the operator's value (or
    /// bindcar's safe default) stands.
    #[test]
    fn test_sidecar_drops_every_operator_reserved_env_var() {
        let reserved = [
            "BIND_API_TOKEN",
            "DISABLE_AUTH",
            "BIND_ALLOW_ANY_SERVICEACCOUNT",
            "BIND_ALLOWED_SERVICE_ACCOUNTS",
            "BIND_ALLOWED_NAMESPACES",
            "BIND_TOKEN_AUDIENCES",
            "BIND_ZONE_DIR",
            "BIND_KEY_DIR",
            "BIND_API_ADDRESS",
            "API_PORT",
            "BINDCAR_ALLOW_INSECURE_AUTH",
            "RNDC_SECRET",
            "RNDC_ALGORITHM",
            "RNDC_KEY_NAME",
            "RNDC_SERVER",
            "NSUPDATE_SERVER",
            "NSUPDATE_PORT",
            "NSUPDATE_SECRET",
            "NSUPDATE_KEY_NAME",
            "NSUPDATE_ALGORITHM",
            "BIND_TLS_CERT",
            "KUBE_API_SERVER",
        ];
        let tenant_value = "tenant-supplied";
        let mut cfg = bindcar_config_with_tls(None);
        cfg.env_vars = Some(
            reserved
                .iter()
                .map(|name| k8s_openapi::api::core::v1::EnvVar {
                    name: (*name).to_string(),
                    value: Some(tenant_value.to_string()),
                    ..Default::default()
                })
                .collect(),
        );

        let c = crate::bind9_resources::build_api_sidecar_container(Some(&cfg), "rndc-key");
        let env = c.env.expect("env");
        for name in reserved {
            assert!(
                !env.iter()
                    .any(|e| e.name == name && e.value.as_deref() == Some(tenant_value)),
                "tenant value for reserved {name} must be dropped"
            );
        }
    }

    /// Documented tuning knobs stay tenant-settable.
    #[test]
    fn test_sidecar_keeps_tenant_tuning_env_vars() {
        let mut cfg = bindcar_config_with_tls(None);
        cfg.env_vars = Some(vec![
            k8s_openapi::api::core::v1::EnvVar {
                name: "RATE_LIMIT_REQUESTS".to_string(),
                value: Some("600".to_string()),
                ..Default::default()
            },
            k8s_openapi::api::core::v1::EnvVar {
                name: "RUST_LOG".to_string(),
                value: Some("debug".to_string()),
                ..Default::default()
            },
        ]);

        let c = crate::bind9_resources::build_api_sidecar_container(Some(&cfg), "rndc-key");
        let env = c.env.expect("env");
        assert!(env.iter().any(|e| e.name == "RATE_LIMIT_REQUESTS"));
        assert!(env.iter().any(|e| e.name == "RUST_LOG"));
    }

    /// With no TLS configured the sidecar must look exactly as it always has — no
    /// TLS env vars, no extra mount. This is the upgrade-safety property.
    #[test]
    fn test_sidecar_has_no_tls_env_when_tls_is_absent() {
        let cfg = bindcar_config_with_tls(None);
        let c = crate::bind9_resources::build_api_sidecar_container(Some(&cfg), "rndc-key");

        let env = c.env.expect("env");
        assert!(
            !env.iter().any(|e| e.name.starts_with("BIND_TLS_")),
            "no BIND_TLS_* env may be set when TLS is not configured"
        );
        let mounts = c.volume_mounts.expect("mounts");
        assert!(!mounts
            .iter()
            .any(|m| m.name == crate::bind9_resources::VOLUME_BINDCAR_TLS));
    }

    /// `enabled: false` is explicit opt-out and must behave like absent.
    #[test]
    fn test_sidecar_has_no_tls_env_when_tls_disabled() {
        let cfg = bindcar_config_with_tls(Some(tls_config(false)));
        let c = crate::bind9_resources::build_api_sidecar_container(Some(&cfg), "rndc-key");

        let env = c.env.expect("env");
        assert!(!env.iter().any(|e| e.name.starts_with("BIND_TLS_")));
    }

    /// Enabling TLS points bindcar at the mounted key pair.
    #[test]
    fn test_sidecar_gets_tls_cert_and_key_when_enabled() {
        let cfg = bindcar_config_with_tls(Some(tls_config(true)));
        let c = crate::bind9_resources::build_api_sidecar_container(Some(&cfg), "rndc-key");

        let env = c.env.expect("env");
        let get = |n: &str| {
            env.iter()
                .find(|e| e.name == n)
                .unwrap_or_else(|| panic!("{n} must be set"))
                .value
                .clone()
                .unwrap_or_default()
        };

        assert!(get("BIND_TLS_CERT").ends_with("tls.crt"));
        assert!(get("BIND_TLS_KEY").ends_with("tls.key"));
        assert!(
            get("BIND_TLS_CERT").starts_with(crate::bind9_resources::BINDCAR_TLS_PATH),
            "cert must live under the mounted TLS directory"
        );

        let mounts = c.volume_mounts.expect("mounts");
        let m = mounts
            .iter()
            .find(|m| m.name == crate::bind9_resources::VOLUME_BINDCAR_TLS)
            .expect("TLS volume must be mounted");
        assert_eq!(m.read_only, Some(true), "TLS material must mount read-only");
    }

    /// The reload interval is passed through when set, and left to bindcar's own
    /// default otherwise.
    #[test]
    fn test_sidecar_reload_interval_passthrough() {
        let mut tls = tls_config(true);
        tls.reload_interval_seconds = Some(30);
        let cfg = bindcar_config_with_tls(Some(tls));
        let c = crate::bind9_resources::build_api_sidecar_container(Some(&cfg), "rndc-key");
        let env = c.env.expect("env");
        assert_eq!(
            env.iter()
                .find(|e| e.name == "BIND_TLS_RELOAD_INTERVAL")
                .and_then(|e| e.value.clone()),
            Some("30".to_string())
        );

        let cfg = bindcar_config_with_tls(Some(tls_config(true)));
        let c = crate::bind9_resources::build_api_sidecar_container(Some(&cfg), "rndc-key");
        let env = c.env.expect("env");
        assert!(
            !env.iter().any(|e| e.name == "BIND_TLS_RELOAD_INTERVAL"),
            "unset interval must defer to bindcar's default, not pin a value"
        );
    }

    /// A tenant-supplied `BIND_TLS_*` env var must not be able to override the
    /// operator-managed one. The kubelet takes the LAST duplicate, so an appended
    /// user value would win (bindy guide 57 section 25).
    #[test]
    fn test_user_env_cannot_override_operator_tls_settings() {
        let mut cfg = bindcar_config_with_tls(Some(tls_config(true)));
        cfg.env_vars = Some(vec![
            k8s_openapi::api::core::v1::EnvVar {
                name: "BIND_TLS_CERT".into(),
                value: Some("/tmp/attacker.crt".into()),
                ..Default::default()
            },
            k8s_openapi::api::core::v1::EnvVar {
                name: "BIND_TLS_RELOAD_INTERVAL".into(),
                value: Some("0".into()),
                ..Default::default()
            },
            k8s_openapi::api::core::v1::EnvVar {
                name: "HARMLESS".into(),
                value: Some("kept".into()),
                ..Default::default()
            },
        ]);

        let c = crate::bind9_resources::build_api_sidecar_container(Some(&cfg), "rndc-key");
        let env = c.env.expect("env");

        let cert: Vec<_> = env.iter().filter(|e| e.name == "BIND_TLS_CERT").collect();
        assert_eq!(cert.len(), 1, "exactly one BIND_TLS_CERT must survive");
        assert_ne!(
            cert[0].value.as_deref(),
            Some("/tmp/attacker.crt"),
            "a tenant must not be able to repoint the TLS certificate"
        );
        assert!(
            !env.iter()
                .any(|e| e.name == "BIND_TLS_RELOAD_INTERVAL" && e.value.as_deref() == Some("0")),
            "a tenant must not be able to pin a rotating certificate"
        );
        assert!(
            env.iter().any(|e| e.name == "HARMLESS"),
            "unreserved user env vars must still pass through"
        );
    }
}

/// Shared child-resource names, owner references and the Service's bindcar
/// configuration: one source of truth for every writer and reader.
#[cfg(test)]
mod shared_names_tests {
    use crate::bind9_resources::{
        build_deployment, build_owner_references, build_pod_disruption_budget, build_service,
        default_rndc_secret_name, instance_configmap_name, resolve_bindcar_config,
        rndc_secret_name, rndc_secret_name_from_deployment,
    };
    use crate::crd::{Bind9Cluster, Bind9Instance, RndcKeyConfig, ServerRole};
    use k8s_openapi::api::apps::v1::Deployment;
    use k8s_openapi::apimachinery::pkg::util::intstr::IntOrString;

    const CLUSTER_BINDCAR_PORT: i32 = 9090;

    fn instance(name: &str, cluster_ref: &str, uid: Option<&str>) -> Bind9Instance {
        let mut metadata = serde_json::json!({ "name": name, "namespace": "dns" });
        if let Some(uid) = uid {
            metadata["uid"] = serde_json::json!(uid);
        }
        serde_json::from_value(serde_json::json!({
            "apiVersion": "bindy.firestoned.io/v1beta1",
            "kind": "Bind9Instance",
            "metadata": metadata,
            "spec": { "clusterRef": cluster_ref, "role": "primary" },
        }))
        .expect("test Bind9Instance must deserialize")
    }

    fn cluster_with(global: serde_json::Value, uid: Option<&str>) -> Bind9Cluster {
        let mut metadata = serde_json::json!({ "name": "prod", "namespace": "dns" });
        if let Some(uid) = uid {
            metadata["uid"] = serde_json::json!(uid);
        }
        serde_json::from_value(serde_json::json!({
            "apiVersion": "bindy.firestoned.io/v1beta1",
            "kind": "Bind9Cluster",
            "metadata": metadata,
            "spec": { "global": global },
        }))
        .expect("test Bind9Cluster must deserialize")
    }

    fn rndc_config(value: serde_json::Value) -> RndcKeyConfig {
        serde_json::from_value(value).expect("test RndcKeyConfig must deserialize")
    }

    fn config_volume_configmap(deployment: &Deployment) -> Option<String> {
        deployment
            .spec
            .as_ref()?
            .template
            .spec
            .as_ref()?
            .volumes
            .as_ref()?
            .iter()
            .find(|v| v.name == "config")
            .and_then(|v| v.config_map.as_ref())
            .map(|cm| cm.name.clone())
    }

    // ---------------------------------------------------------------- B3

    #[test]
    fn test_rndc_secret_name_defaults_to_instance_rndc_key() {
        let inst = instance("primary-0", "", Some("uid-1"));
        let name = rndc_secret_name(&inst, &RndcKeyConfig::default());
        assert_eq!(name, "primary-0-rndc-key");
        assert_eq!(name, default_rndc_secret_name("primary-0"));
    }

    #[test]
    fn test_rndc_secret_name_mounts_the_mirror_for_a_secret_ref() {
        // ADR-0023: a secretRef is mirrored into {instance}-rndc-key, which
        // the pods mount; the referenced Secret itself is never mounted.
        let inst = instance("primary-0", "", Some("uid-1"));
        let config = rndc_config(serde_json::json!({
            "secretRef": { "name": "bindy-corp-rndc" },
            "secret": { "metadata": { "name": "ignored-inline" } },
        }));
        assert_eq!(rndc_secret_name(&inst, &config), "primary-0-rndc-key");
    }

    #[test]
    fn test_rndc_secret_name_uses_inline_secret_name() {
        let inst = instance("primary-0", "", Some("uid-1"));
        let config = rndc_config(serde_json::json!({
            "secret": { "metadata": { "name": "inline-rndc" } },
        }));
        assert_eq!(rndc_secret_name(&inst, &config), "inline-rndc");
    }

    #[test]
    fn test_rndc_secret_name_from_deployment_reads_mounted_secret() {
        let inst = instance("primary-0", "", Some("uid-1"));
        let deployment =
            build_deployment("primary-0", "dns", &inst, None, None, "corp-rndc").expect("build");
        assert_eq!(
            rndc_secret_name_from_deployment(&deployment).as_deref(),
            Some("corp-rndc")
        );
    }

    #[test]
    fn test_rndc_secret_name_from_deployment_without_volume_is_none() {
        assert_eq!(
            rndc_secret_name_from_deployment(&Deployment::default()),
            None
        );
    }

    // ---------------------------------------------------------------- B8

    #[test]
    fn test_instance_configmap_name_standalone_uses_instance_name() {
        let inst = instance("solo", "", Some("uid-1"));
        assert_eq!(instance_configmap_name("solo", &inst), "solo-config");
    }

    #[test]
    fn test_instance_configmap_name_with_cluster_ref_uses_cluster_name() {
        // A user-created instance (no managed-by label) with a clusterRef
        // mounts the cluster's shared ConfigMap, like a managed one.
        let inst = instance("user-made", "prod", Some("uid-1"));
        assert_eq!(instance_configmap_name("user-made", &inst), "prod-config");
    }

    #[test]
    fn test_deployment_mounts_instance_configmap_name() {
        for inst in [
            instance("solo", "", Some("uid-1")),
            instance("user-made", "prod", Some("uid-2")),
        ] {
            let name = inst.metadata.name.clone().expect("name");
            let deployment = build_deployment(&name, "dns", &inst, None, None, "k").expect("build");
            assert_eq!(
                config_volume_configmap(&deployment),
                Some(instance_configmap_name(&name, &inst))
            );
        }
    }

    // ---------------------------------------------------------------- B6

    #[test]
    fn test_build_service_honours_cluster_bindcar_port() {
        let inst = instance("primary-0", "prod", Some("uid-1"));
        let cluster = cluster_with(
            serde_json::json!({ "bindcarConfig": { "port": CLUSTER_BINDCAR_PORT } }),
            Some("cluster-uid"),
        );
        let resolved = resolve_bindcar_config(&inst, Some(&cluster), None);
        let service =
            build_service("primary-0", "dns", &inst, resolved.as_ref(), None).expect("build");
        let http = service
            .spec
            .expect("spec")
            .ports
            .expect("ports")
            .into_iter()
            .find(|p| p.name.as_deref() == Some("http"))
            .expect("http port");
        assert_eq!(
            http.target_port,
            Some(IntOrString::Int(CLUSTER_BINDCAR_PORT))
        );
    }

    #[test]
    fn test_build_service_honours_cluster_bindcar_service_spec() {
        let inst = instance("primary-0", "prod", Some("uid-1"));
        let cluster = cluster_with(
            serde_json::json!({ "bindcarConfig": { "serviceSpec": { "type": "NodePort" } } }),
            Some("cluster-uid"),
        );
        let resolved = resolve_bindcar_config(&inst, Some(&cluster), None);
        let service =
            build_service("primary-0", "dns", &inst, resolved.as_ref(), None).expect("build");
        assert_eq!(
            service.spec.expect("spec").type_.as_deref(),
            Some("NodePort")
        );
    }

    // --------------------------------------------------------------- B15e

    #[test]
    fn test_build_owner_references_requires_uid() {
        let inst = instance("primary-0", "", None);
        assert!(build_owner_references(&inst).is_err());
    }

    #[test]
    fn test_build_owner_references_rejects_empty_uid() {
        let inst = instance("primary-0", "", Some(""));
        assert!(build_owner_references(&inst).is_err());
    }

    #[test]
    fn test_build_owner_references_keeps_controller_and_block_owner_deletion() {
        let inst = instance("primary-0", "", Some("uid-1"));
        let refs = build_owner_references(&inst).expect("owner refs");
        assert_eq!(refs.len(), 1);
        let owner = &refs[0];
        assert_eq!(owner.uid, "uid-1");
        assert_eq!(owner.name, "primary-0");
        assert_eq!(owner.kind, "Bind9Instance");
        assert_eq!(owner.api_version, "bindy.firestoned.io/v1beta1");
        assert_eq!(owner.controller, Some(true));
        assert_eq!(owner.block_owner_deletion, Some(true));
    }

    #[test]
    fn test_build_deployment_requires_instance_uid() {
        let inst = instance("primary-0", "", None);
        assert!(build_deployment("primary-0", "dns", &inst, None, None, "k").is_err());
    }

    #[test]
    fn test_build_service_requires_instance_uid() {
        let inst = instance("primary-0", "", None);
        assert!(build_service("primary-0", "dns", &inst, None, None).is_err());
    }

    #[test]
    fn test_build_pdb_requires_cluster_uid() {
        let cluster = cluster_with(serde_json::json!({}), None);
        assert!(
            build_pod_disruption_budget("prod", "dns", ServerRole::Primary, Some(&cluster))
                .is_err()
        );
    }
}

/// The cluster and instance ConfigMap builders render through one shared
/// options builder and one shared ConfigMap body. An instance that adds
/// nothing of its own (no `spec.config`, no `configMapRefs`, no role
/// `allowTransfer`) must render byte-for-byte the files its cluster renders.
#[cfg(test)]
mod cluster_instance_config_parity_tests {
    use crate::bind9_resources::{build_cluster_configmap, build_configmap};
    use crate::crd::{Bind9Cluster, Bind9Instance};
    use serde_json::{json, Value};

    fn cluster(global: Value) -> Bind9Cluster {
        serde_json::from_value(json!({
            "apiVersion": "bindy.firestoned.io/v1beta1",
            "kind": "Bind9Cluster",
            "metadata": { "name": "parity", "namespace": "dns", "uid": "cluster-uid" },
            "spec": { "global": global },
        }))
        .expect("test Bind9Cluster must deserialize")
    }

    fn silent_instance() -> Bind9Instance {
        serde_json::from_value(json!({
            "apiVersion": "bindy.firestoned.io/v1beta1",
            "kind": "Bind9Instance",
            "metadata": { "name": "parity-0", "namespace": "dns", "uid": "instance-uid" },
            "spec": { "clusterRef": "parity", "role": "primary" },
        }))
        .expect("test Bind9Instance must deserialize")
    }

    fn globals() -> Vec<Value> {
        vec![
            json!({}),
            json!({
                "recursion": true,
                "allowQuery": ["10.0.0.0/8", "any"],
                "allowTransfer": ["192.0.2.1"],
                "forwarders": ["9.9.9.9", "2001:db8::1"],
                "listenOn": ["10.1.1.1"],
                "listenOnV6": ["::1"],
                "rateLimit": { "responsesPerSecond": 0 },
                "dnssec": { "validation": false },
            }),
            json!({
                "allowTransfer": [],
                "rateLimit": { "responsesPerSecond": 40 },
                "dnssec": {
                    "validation": true,
                    "signing": { "enabled": true, "policy": "corp", "nsec3": true },
                },
            }),
        ]
    }

    #[test]
    fn a_silent_instance_renders_its_clusters_files() {
        for global in globals() {
            let cluster = cluster(global.clone());
            let instance = silent_instance();

            let cluster_cm = build_cluster_configmap("parity", "dns", &cluster).unwrap();
            let instance_cm =
                build_configmap("parity-0", "dns", &instance, Some(&cluster), None).unwrap();

            let cluster_data = cluster_cm.data.unwrap();
            let instance_data = instance_cm.data.unwrap();
            assert_eq!(
                cluster_data, instance_data,
                "instance and cluster ConfigMaps diverge for global {global}"
            );
            for (file, body) in &cluster_data {
                assert!(
                    !body.contains("{{"),
                    "{file} keeps a template placeholder for global {global}: {body}"
                );
            }
        }
    }
}
