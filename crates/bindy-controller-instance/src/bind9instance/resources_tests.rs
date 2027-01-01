// Copyright (c) 2025 Erick Bourgeois, firestoned
// SPDX-License-Identifier: Apache-2.0

//! Unit tests for `resources.rs`
//!
//! These tests document expected behavior for Kubernetes resource management.
//! Full implementation requires Kubernetes API mocking infrastructure.

#[cfg(test)]
mod tests {
    // ========================================================================
    // RNDC Secret Creation and Rotation Tests
    // ========================================================================

    // ========================================================================
    // Pod Restart After Rotation Tests (Phase 5)
    // ========================================================================

    // ----------------------------------------------------------------
    // evaluate_existing_rndc_secret: pure decision-logic tests
    //
    // Regression coverage for the malformed-Secret bug: after deleting a
    // malformed Secret, control previously continued into the rotation /
    // algorithm checks on the stale in-memory copy and could early-return
    // WITHOUT recreating the Secret, leaving the Deployment mounting a
    // Secret that no longer exists.
    // ----------------------------------------------------------------

    use crate::bind9instance::resources::{evaluate_existing_rndc_secret, RndcSecretAction};
    use crate::crd::{RndcAlgorithm, RndcKeyConfig};
    use k8s_openapi::api::core::v1::Secret;
    use k8s_openapi::ByteString;
    use std::collections::BTreeMap;

    fn rndc_config(auto_rotate: bool) -> RndcKeyConfig {
        RndcKeyConfig {
            auto_rotate,
            rotate_after: "720h".to_string(),
            secret_ref: None,
            secret: None,
            algorithm: RndcAlgorithm::HmacSha256,
        }
    }

    fn valid_secret_data() -> BTreeMap<String, ByteString> {
        let mut data = BTreeMap::new();
        data.insert(
            "key-name".to_string(),
            ByteString(b"bindy-operator".to_vec()),
        );
        data.insert("algorithm".to_string(), ByteString(b"hmac-sha256".to_vec()));
        data.insert("secret".to_string(), ByteString(b"c2VjcmV0".to_vec()));
        data
    }

    fn secret_with_data(data: Option<BTreeMap<String, ByteString>>) -> Secret {
        Secret {
            metadata: k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta {
                name: Some("test-rndc-key".to_string()),
                ..Default::default()
            },
            data,
            ..Default::default()
        }
    }

    // ----------------------------------------------------------------
    // ADR-0023: a secretRef key mirrored into {instance}-rndc-key
    // ----------------------------------------------------------------

    use crate::bind9instance::resources::{mirror_step, validate_rndc_secret_ref, MirrorStep};
    use bindy_bind9::bind9::rndc::create_rndc_mirror_secret;
    use bindy_bind9::bind9::RndcKeyData;

    const MIRROR: &str = "primary-0-rndc-key";
    const SOURCE: &str = "bindy-corp-rndc";

    fn key(secret: &str) -> RndcKeyData {
        RndcKeyData {
            name: "corp-key".to_string(),
            algorithm: RndcAlgorithm::HmacSha256,
            secret: secret.to_string(),
        }
    }

    fn secret_ref_config(name: &str) -> RndcKeyConfig {
        serde_json::from_value(serde_json::json!({"secretRef": {"name": name}}))
            .expect("valid RndcKeyConfig")
    }

    /// The source's `resourceVersion` the mirror records (ADR-0024).
    const V1: &str = "7";
    const V2: &str = "8";

    fn mirror(secret: &str, source: &str, version: &str) -> Secret {
        create_rndc_mirror_secret("dns", MIRROR, &key(secret), source, Some(version))
    }

    #[test]
    fn a_missing_mirror_is_written_without_a_rollout() {
        // The Deployment is created (or its template changes) with it.
        assert_eq!(
            mirror_step(None, &key("c2VjcmV0"), SOURCE, Some(V1)),
            MirrorStep::Write { rolls_pods: false }
        );
    }

    #[test]
    fn an_up_to_date_mirror_is_kept() {
        assert_eq!(
            mirror_step(
                Some(&mirror("c2VjcmV0", SOURCE, V1)),
                &key("c2VjcmV0"),
                SOURCE,
                Some(V1)
            ),
            MirrorStep::Keep
        );
    }

    #[test]
    fn a_changed_source_key_rewrites_the_mirror_and_rolls_the_pods() {
        assert_eq!(
            mirror_step(
                Some(&mirror("b2xkLWtleQ==", SOURCE, V1)),
                &key("bmV3LWtleQ=="),
                SOURCE,
                Some(V2)
            ),
            MirrorStep::Write { rolls_pods: true }
        );
    }

    #[test]
    fn a_renamed_source_with_the_same_key_rewrites_the_mirror_only() {
        assert_eq!(
            mirror_step(
                Some(&mirror("c2VjcmV0", "bindy-old", V1)),
                &key("c2VjcmV0"),
                SOURCE,
                Some(V1)
            ),
            MirrorStep::Write { rolls_pods: false }
        );
    }

    #[test]
    fn a_new_source_version_with_the_same_key_rewrites_the_mirror_only() {
        // A label edit on the source bumps its resourceVersion: the mirror
        // records the new one (or it would look stale forever) and the pods
        // keep their key.
        assert_eq!(
            mirror_step(
                Some(&mirror("c2VjcmV0", SOURCE, V1)),
                &key("c2VjcmV0"),
                SOURCE,
                Some(V2)
            ),
            MirrorStep::Write { rolls_pods: false }
        );
    }

    #[test]
    fn a_generated_key_replaced_by_a_mirror_rolls_the_pods() {
        // Switching from a generated key to a secretRef keeps the Secret
        // name, so the pod template does not change on its own.
        let generated = secret_with_data(Some(valid_secret_data()));
        assert_eq!(
            mirror_step(Some(&generated), &key("bmV3LWtleQ=="), SOURCE, Some(V1)),
            MirrorStep::Write { rolls_pods: true }
        );
    }

    #[test]
    fn a_mirror_is_recreated_when_the_instance_switches_to_a_generated_key() {
        let action =
            evaluate_existing_rndc_secret(&mirror("c2VjcmV0", SOURCE, V1), &rndc_config(true))
                .unwrap();
        assert!(
            matches!(
                action,
                RndcSecretAction::Recreate(AuditReason::ModeSwitch, _)
            ),
            "a mirror must never be kept or rotated as a generated key, got {action:?}"
        );
    }

    // ----------------------------------------------------------------
    // On-demand rotation: `bindy.firestoned.io/rotate-rndc-key` on the
    // instance replaces the generated key and rolls the pods, whatever
    // `autoRotate` says. The Secret records the request it served, so one
    // request rotates once.
    // ----------------------------------------------------------------

    use crate::bind9instance::resources::{requested_rndc_rotation, rndc_rotation_request_pending};

    fn secret_serving_request(request: Option<&str>) -> Secret {
        let mut secret = secret_with_data(Some(valid_secret_data()));
        if let Some(request) = request {
            secret.metadata.annotations = Some(BTreeMap::from([(
                bindy_api::constants::ANNOTATION_RNDC_ROTATION_REQUEST_SERVED.to_string(),
                request.to_string(),
            )]));
        }
        secret
    }

    fn instance_requesting(request: Option<&str>) -> crate::crd::Bind9Instance {
        let mut instance: crate::crd::Bind9Instance = serde_json::from_value(serde_json::json!({
            "apiVersion": "bindy.firestoned.io/v1beta1",
            "kind": "Bind9Instance",
            "metadata": {"name": "primary-0", "namespace": "dns"},
            "spec": {"clusterRef": "", "role": "primary"}
        }))
        .expect("valid Bind9Instance");
        if let Some(request) = request {
            instance.metadata.annotations = Some(BTreeMap::from([(
                bindy_api::constants::ANNOTATION_RNDC_ROTATE_REQUEST.to_string(),
                request.to_string(),
            )]));
        }
        instance
    }

    #[test]
    fn the_rotation_request_is_read_from_the_instance_annotation() {
        assert_eq!(
            requested_rndc_rotation(&instance_requesting(Some("2026-12-29T10:00Z"))),
            Some("2026-12-29T10:00Z")
        );
        assert_eq!(requested_rndc_rotation(&instance_requesting(None)), None);
    }

    #[test]
    fn a_blank_rotation_request_is_no_request() {
        assert_eq!(
            requested_rndc_rotation(&instance_requesting(Some("  "))),
            None
        );
    }

    #[test]
    fn a_new_rotation_request_is_pending_even_without_auto_rotate() {
        let secret = secret_serving_request(None);
        assert!(rndc_rotation_request_pending(&secret, Some("incident-42")));
    }

    #[test]
    fn a_served_rotation_request_is_not_pending() {
        let secret = secret_serving_request(Some("incident-42"));
        assert!(!rndc_rotation_request_pending(&secret, Some("incident-42")));
    }

    #[test]
    fn a_changed_rotation_request_is_pending_again() {
        let secret = secret_serving_request(Some("incident-42"));
        assert!(rndc_rotation_request_pending(&secret, Some("incident-43")));
    }

    #[test]
    fn no_rotation_request_is_never_pending() {
        let secret = secret_serving_request(None);
        assert!(!rndc_rotation_request_pending(&secret, None));
    }

    // The reconcile fast path must notice a mirror behind its source, from
    // metadata alone (ADR-0024 Decision 3): the mirror records the source's
    // resourceVersion.
    use crate::bind9instance::resources::secret_ref_mirror_stale;
    use bindy_controller_sdk::audit::AuditReason;

    fn source_meta(version: &str) -> ObjectMeta {
        ObjectMeta {
            name: Some(SOURCE.to_string()),
            resource_version: Some(version.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn a_mirror_recording_its_sources_version_is_not_stale() {
        assert!(!secret_ref_mirror_stale(
            &secret_ref_config(SOURCE),
            Some(&source_meta(V1)),
            Some(&mirror("c2VjcmV0", SOURCE, V1).metadata)
        ));
    }

    #[test]
    fn a_mirror_behind_its_source_is_stale() {
        assert!(secret_ref_mirror_stale(
            &secret_ref_config(SOURCE),
            Some(&source_meta(V2)),
            Some(&mirror("c2VjcmV0", SOURCE, V1).metadata)
        ));
    }

    #[test]
    fn a_mirror_of_another_source_or_without_a_recorded_version_is_stale() {
        let config = secret_ref_config(SOURCE);
        assert!(secret_ref_mirror_stale(
            &config,
            Some(&source_meta(V1)),
            Some(&mirror("c2VjcmV0", "bindy-old", V1).metadata)
        ));
        // A mirror written before ADR-0024 records no version.
        let mut unversioned = mirror("c2VjcmV0", SOURCE, V1);
        unversioned
            .metadata
            .annotations
            .as_mut()
            .expect("annotations")
            .remove(crate::constants::ANNOTATION_RNDC_SOURCE_VERSION);
        assert!(secret_ref_mirror_stale(
            &config,
            Some(&source_meta(V1)),
            Some(&unversioned.metadata)
        ));
    }

    #[test]
    fn a_missing_source_or_mirror_forces_a_reconcile_that_reports_it() {
        let config = secret_ref_config(SOURCE);
        assert!(secret_ref_mirror_stale(
            &config,
            None,
            Some(&mirror("c2VjcmV0", SOURCE, V1).metadata)
        ));
        assert!(secret_ref_mirror_stale(
            &config,
            Some(&source_meta(V1)),
            None
        ));
    }

    #[test]
    fn a_generated_key_is_never_mirror_stale() {
        assert!(!secret_ref_mirror_stale(&rndc_config(false), None, None));
    }

    #[test]
    fn a_secret_ref_without_the_bindy_prefix_is_refused() {
        let err = validate_rndc_secret_ref("primary-0", &secret_ref_config("other-tenant-tsig"))
            .expect_err("foreign Secret must be refused")
            .to_string();
        assert!(err.contains("bindy-"), "{err}");
    }

    #[test]
    fn a_secret_ref_naming_its_own_mirror_is_refused() {
        // An instance named bindy-x would otherwise overwrite the user's
        // bindy-x-rndc-key with the mirror.
        assert!(
            validate_rndc_secret_ref("bindy-x", &secret_ref_config("bindy-x-rndc-key")).is_err()
        );
    }

    #[test]
    fn a_bindy_secret_ref_and_a_generated_key_are_accepted() {
        validate_rndc_secret_ref("primary-0", &secret_ref_config(SOURCE)).expect("bindy- name");
        validate_rndc_secret_ref("primary-0", &rndc_config(false)).expect("no secretRef");
    }

    #[test]
    fn evaluate_rndc_secret_recreates_when_data_missing() {
        let secret = secret_with_data(None);
        let action = evaluate_existing_rndc_secret(&secret, &rndc_config(false)).unwrap();
        assert!(
            matches!(action, RndcSecretAction::Recreate(..)),
            "Secret without data must be recreated, got {action:?}"
        );
    }

    #[test]
    fn evaluate_rndc_secret_recreates_when_required_keys_missing() {
        let mut data = valid_secret_data();
        data.remove("secret");
        let secret = secret_with_data(Some(data));
        let action = evaluate_existing_rndc_secret(&secret, &rndc_config(false)).unwrap();
        assert!(
            matches!(action, RndcSecretAction::Recreate(..)),
            "Secret missing required keys must be recreated, got {action:?}"
        );
    }

    #[test]
    fn evaluate_rndc_secret_recreates_malformed_even_with_auto_rotate() {
        // The original bug: a malformed Secret with auto_rotate enabled fell
        // into the rotation-annotation branch after deletion and returned
        // early without recreating. Malformedness must win over rotation.
        let secret = secret_with_data(None);
        let action = evaluate_existing_rndc_secret(&secret, &rndc_config(true)).unwrap();
        assert!(
            matches!(action, RndcSecretAction::Recreate(..)),
            "malformed Secret must be recreated regardless of rotation config, got {action:?}"
        );
    }

    #[test]
    fn evaluate_rndc_secret_keeps_valid_secret() {
        let secret = secret_with_data(Some(valid_secret_data()));
        let action = evaluate_existing_rndc_secret(&secret, &rndc_config(false)).unwrap();
        assert_eq!(action, RndcSecretAction::Keep);
    }

    #[test]
    fn evaluate_rndc_secret_recreates_on_algorithm_mismatch() {
        let secret = secret_with_data(Some(valid_secret_data()));
        let mut config = rndc_config(false);
        config.algorithm = RndcAlgorithm::HmacSha512;
        let action = evaluate_existing_rndc_secret(&secret, &config).unwrap();
        assert!(
            matches!(action, RndcSecretAction::Recreate(..)),
            "algorithm drift must recreate the Secret, got {action:?}"
        );
    }

    #[test]
    fn evaluate_rndc_secret_adds_annotations_when_rotation_enabled() {
        let secret = secret_with_data(Some(valid_secret_data()));
        let action = evaluate_existing_rndc_secret(&secret, &rndc_config(true)).unwrap();
        assert_eq!(action, RndcSecretAction::AddRotationAnnotations);
    }

    #[test]
    fn evaluate_rndc_secret_rotates_when_due() {
        use k8s_openapi::jiff::{SignedDuration as Duration, Timestamp};

        let mut secret = secret_with_data(Some(valid_secret_data()));
        let mut annotations = std::collections::BTreeMap::new();
        annotations.insert(
            crate::constants::ANNOTATION_RNDC_CREATED_AT.to_string(),
            (Timestamp::now() - Duration::from_hours(2)).to_string(),
        );
        annotations.insert(
            crate::constants::ANNOTATION_RNDC_ROTATE_AT.to_string(),
            (Timestamp::now() - Duration::from_mins(5)).to_string(),
        );
        annotations.insert(
            crate::constants::ANNOTATION_RNDC_ROTATION_COUNT.to_string(),
            "0".to_string(),
        );
        secret.metadata.annotations = Some(annotations);

        let action = evaluate_existing_rndc_secret(&secret, &rndc_config(true)).unwrap();
        assert_eq!(action, RndcSecretAction::Rotate);
    }

    // ----------------------------------------------------------------
    // F-001: validate_user_pod_shape: pure-function tests
    // ----------------------------------------------------------------

    use crate::bind9instance::resources::validate_user_pod_shape_for_test;
    use crate::crd::{
        Bind9Cluster, Bind9ClusterCommonSpec, Bind9ClusterSpec, Bind9Instance, Bind9InstanceSpec,
        ServerRole,
    };
    use k8s_openapi::api::core::v1::{HostPathVolumeSource, Volume, VolumeMount};
    use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;

    fn instance_with_volumes(volumes: Vec<Volume>, mounts: Vec<VolumeMount>) -> Bind9Instance {
        #[allow(deprecated)]
        Bind9Instance {
            metadata: ObjectMeta {
                name: Some("test-instance".to_string()),
                namespace: Some("tenant-a".to_string()),
                ..Default::default()
            },
            spec: Bind9InstanceSpec {
                placement: None,
                cluster_ref: String::new(),
                role: ServerRole::Primary,
                replicas: Some(1),
                version: None,
                image: None,
                config_map_refs: None,
                config: None,
                primary_servers: None,
                volumes: if volumes.is_empty() {
                    None
                } else {
                    Some(volumes)
                },
                volume_mounts: if mounts.is_empty() {
                    None
                } else {
                    Some(mounts)
                },
                rndc_secret_ref: None,
                rndc_key: None,
                storage: None,
                bindcar_config: None,
            },
            status: None,
        }
    }

    #[test]
    fn validate_pod_shape_accepts_default_instance() {
        let inst = instance_with_volumes(vec![], vec![]);
        validate_user_pod_shape_for_test(&inst, None, None).expect("default instance must pass");
    }

    #[test]
    fn validate_pod_shape_rejects_hostpath_on_instance() {
        let inst = instance_with_volumes(
            vec![Volume {
                name: "host-root".into(),
                host_path: Some(HostPathVolumeSource {
                    path: "/".into(),
                    type_: Some("Directory".into()),
                }),
                ..Default::default()
            }],
            vec![],
        );
        let err = validate_user_pod_shape_for_test(&inst, None, None)
            .expect_err("hostPath on instance must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("Bind9Instance test-instance spec.volumes"),
            "{msg}"
        );
    }

    #[test]
    fn validate_pod_shape_rejects_mount_outside_data() {
        let inst = instance_with_volumes(
            vec![],
            vec![VolumeMount {
                name: "evil".into(),
                mount_path: "/etc/passwd".into(),
                ..Default::default()
            }],
        );
        let err = validate_user_pod_shape_for_test(&inst, None, None)
            .expect_err("/etc/passwd mount must be rejected");
        assert!(err.to_string().contains("spec.volumeMounts"));
    }

    #[test]
    fn validate_pod_shape_rejects_foreign_dnssec_keys_secret() {
        // H2: spec.dnssec.signing.keysFrom.secretRef mounts an arbitrary
        // in-namespace Secret, bypassing the volume allow-list and the
        // pod-shape admission policy. A secret name without the required
        // `bindy-` prefix (e.g. another tenant's RNDC key) must be rejected.
        let mut inst = instance_with_volumes(vec![], vec![]);
        inst.spec.config = Some(
            serde_json::from_value(serde_json::json!({
                "dnssec": {
                    "signing": {
                        "enabled": true,
                        "keysFrom": { "secretRef": { "name": "production-primary-rndc-key" } }
                    }
                }
            }))
            .expect("valid Bind9Config json"),
        );
        let err = validate_user_pod_shape_for_test(&inst, None, None)
            .expect_err("foreign DNSSEC keys secret must be rejected");
        // `{:#}` renders the full anyhow context chain (outer context + source).
        let msg = format!("{err:#}");
        assert!(msg.contains("keysFrom"), "{msg}");
        assert!(msg.contains("production-primary-rndc-key"), "{msg}");
    }

    #[test]
    fn validate_pod_shape_accepts_bindy_prefixed_dnssec_keys_secret() {
        // A tenant's own DNSSEC key Secret named with the `bindy-` prefix is
        // permitted, matching the user-secret volume allow-list.
        let mut inst = instance_with_volumes(vec![], vec![]);
        inst.spec.config = Some(
            serde_json::from_value(serde_json::json!({
                "dnssec": {
                    "signing": {
                        "enabled": true,
                        "keysFrom": { "secretRef": { "name": "bindy-my-dnssec-keys" } }
                    }
                }
            }))
            .expect("valid Bind9Config json"),
        );
        validate_user_pod_shape_for_test(&inst, None, None)
            .expect("bindy- prefixed DNSSEC keys secret must be accepted");
    }

    #[test]
    fn validate_pod_shape_rejects_hostpath_inherited_from_cluster() {
        let inst = instance_with_volumes(vec![], vec![]);
        let cluster = Bind9Cluster {
            metadata: ObjectMeta {
                name: Some("malicious-cluster".to_string()),
                namespace: Some("tenant-a".to_string()),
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
                    volumes: Some(vec![Volume {
                        name: "host".into(),
                        host_path: Some(HostPathVolumeSource {
                            path: "/var/lib/kubelet".into(),
                            type_: None,
                        }),
                        ..Default::default()
                    }]),
                    volume_mounts: None,
                },
            },
            status: None,
        };
        let err = validate_user_pod_shape_for_test(&inst, Some(&cluster), None)
            .expect_err("inherited hostPath must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("Bind9Cluster tenant-a/malicious-cluster spec.volumes"),
            "{msg}"
        );
    }

    // ------------------------------------------------------------------
    // validate_user_pod_shape: placement
    // ------------------------------------------------------------------
    //
    // Placement is validated at EVERY level, not just the winning one, so a
    // user is told about a bad block even while a more specific block shadows
    // it. Without these, a bad role-level block on a cluster whose instance
    // overrides placement would reconcile silently and only surface later.

    mod placement_validation {
        use super::{Bind9Cluster, Bind9ClusterCommonSpec, Bind9ClusterSpec, Bind9Instance};
        use crate::bind9instance::resources::validate_user_pod_shape_for_test;
        use crate::crd::{PlacementConfig, PrimaryConfig, SecondaryConfig, SpreadRule};

        fn rule(topology_key: &str) -> SpreadRule {
            SpreadRule {
                topology_key: topology_key.into(),
                max_skew: None,
                when_unsatisfiable: None,
                scope: None,
                min_domains: None,
                node_affinity_policy: None,
                node_taints_policy: None,
            }
        }

        fn bad_placement() -> PlacementConfig {
            // Duplicate (topologyKey, whenUnsatisfiable): Kubernetes requires
            // the pair to be unique and rejects the Pod outright.
            PlacementConfig {
                spread: Some(vec![
                    rule("topology.kubernetes.io/zone"),
                    rule("topology.kubernetes.io/zone"),
                ]),
            }
        }

        fn instance(placement: Option<PlacementConfig>) -> Bind9Instance {
            let mut i = super::instance_with_volumes(vec![], vec![]);
            i.spec.placement = placement;
            i
        }

        fn cluster(common: Bind9ClusterCommonSpec) -> Bind9Cluster {
            Bind9Cluster::new("my-dns", Bind9ClusterSpec { common })
        }

        fn empty_common() -> Bind9ClusterCommonSpec {
            Bind9ClusterCommonSpec {
                version: Some("9.18".into()),
                primary: None,
                secondary: None,
                image: None,
                config_map_refs: None,
                global: None,
                rndc_secret_refs: None,
                acls: None,
                volumes: None,
                volume_mounts: None,
            }
        }

        #[test]
        fn accepts_a_valid_placement_block() {
            let inst = instance(Some(PlacementConfig {
                spread: Some(vec![rule("topology.kubernetes.io/zone")]),
            }));
            assert!(validate_user_pod_shape_for_test(&inst, None, None).is_ok());
        }

        #[test]
        fn accepts_an_absent_placement_block() {
            let inst = instance(None);
            assert!(validate_user_pod_shape_for_test(&inst, None, None).is_ok());
        }

        #[test]
        fn rejects_a_bad_instance_level_block() {
            let inst = instance(Some(bad_placement()));
            let err = validate_user_pod_shape_for_test(&inst, None, None)
                .expect_err("duplicate spread rules must be rejected");
            let msg = format!("{err:#}");
            assert!(
                msg.contains("spec.placement"),
                "error must name the offending field: {msg}"
            );
        }

        #[test]
        fn rejects_a_bad_role_level_block_even_when_the_instance_overrides_it() {
            // The instance sets its own (valid) placement, so the cluster block
            // never reaches a Pod, but it is still wrong and the user should
            // hear about it now rather than after an unrelated edit.
            let inst = instance(Some(PlacementConfig {
                spread: Some(vec![rule("topology.kubernetes.io/zone")]),
            }));
            let mut common = empty_common();
            common.primary = Some(PrimaryConfig {
                placement: Some(bad_placement()),
                ..Default::default()
            });
            let c = cluster(common);

            let err = validate_user_pod_shape_for_test(&inst, Some(&c), None)
                .expect_err("a shadowed but invalid role block must still be rejected");
            assert!(
                format!("{err:#}").contains("spec.primary.placement"),
                "error must name the role block: {err:#}"
            );
        }

        #[test]
        fn rejects_a_bad_secondary_block() {
            let inst = instance(None);
            let mut common = empty_common();
            common.secondary = Some(SecondaryConfig {
                placement: Some(bad_placement()),
                ..Default::default()
            });
            let c = cluster(common);

            let err = validate_user_pod_shape_for_test(&inst, Some(&c), None)
                .expect_err("an invalid secondary block must be rejected");
            assert!(
                format!("{err:#}").contains("spec.secondary.placement"),
                "error must name the role block: {err:#}"
            );
        }
    }

    // ==================================================================
    // Placement convergence
    // ==================================================================
    //
    // This is the machinery that decides whether a live Deployment gets a
    // scheduling change at all, and how that change is expressed as a patch.
    // It is the part most likely to break silently: a regression here does not
    // fail loudly, it just leaves a running Deployment with stale constraints
    // while every other test stays green.

    mod placement_convergence {
        use crate::bind9_resources::build_deployment;
        use crate::bind9instance::deployment_labels_are_current_for_test as deployment_labels_are_current;
        use crate::bind9instance::resources::{
            build_placement_patch_for_test as build_placement_patch,
            deployment_needs_update_for_test as deployment_needs_update,
        };
        use crate::crd::{
            Bind9Cluster, Bind9ClusterCommonSpec, Bind9ClusterSpec, Bind9Instance,
            Bind9InstanceSpec, PlacementConfig, PrimaryConfig, ServerRole, SpreadRule,
            WhenUnsatisfiable,
        };
        use k8s_openapi::api::apps::v1::Deployment;
        use kube::api::ObjectMeta;

        fn instance(name: &str, cluster_ref: &str) -> Bind9Instance {
            #[allow(deprecated)]
            Bind9Instance {
                metadata: ObjectMeta {
                    name: Some(name.into()),
                    namespace: Some("dns".into()),
                    uid: Some("test-instance-uid".into()),
                    ..Default::default()
                },
                spec: Bind9InstanceSpec {
                    cluster_ref: cluster_ref.to_string(),
                    role: ServerRole::Primary,
                    replicas: Some(1),
                    version: Some("9.18".into()),
                    image: None,
                    config_map_refs: None,
                    config: None,
                    primary_servers: None,
                    volumes: None,
                    volume_mounts: None,
                    rndc_secret_ref: None,
                    rndc_key: None,
                    storage: None,
                    placement: None,
                    bindcar_config: None,
                },
                status: None,
            }
        }

        fn cluster(primaries: i32, placement: Option<PlacementConfig>) -> Bind9Cluster {
            Bind9Cluster::new(
                "my-dns",
                Bind9ClusterSpec {
                    common: Bind9ClusterCommonSpec {
                        version: Some("9.18".into()),
                        primary: Some(PrimaryConfig {
                            replicas: Some(primaries),
                            placement,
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

        fn deployment_for(cluster_spec: Option<&Bind9Cluster>) -> Deployment {
            let inst = instance("my-dns-primary-0", "my-dns");
            build_deployment(
                "my-dns-primary-0",
                "dns",
                &inst,
                cluster_spec,
                None,
                "rndc-key",
            )
            .expect("build_deployment")
        }

        fn zone_rule(when: WhenUnsatisfiable) -> PlacementConfig {
            PlacementConfig {
                spread: Some(vec![SpreadRule {
                    topology_key: "topology.kubernetes.io/zone".into(),
                    max_skew: Some(1),
                    when_unsatisfiable: Some(when),
                    scope: None,
                    min_domains: None,
                    node_affinity_policy: None,
                    node_taints_policy: None,
                }]),
            }
        }

        // ---------------- deployment_needs_update ----------------

        #[test]
        fn detects_a_constraint_being_added() {
            // The upgrade case: a Deployment created before this feature has no
            // constraints, and must be recognised as stale.
            let current = deployment_for(Some(&cluster(1, None)));
            let desired = deployment_for(Some(&cluster(3, None)));
            assert!(current
                .spec
                .as_ref()
                .unwrap()
                .template
                .spec
                .as_ref()
                .unwrap()
                .topology_spread_constraints
                .is_none());
            assert!(deployment_needs_update(&current, &desired));
        }

        #[test]
        fn detects_a_constraint_being_changed() {
            let current = deployment_for(Some(&cluster(
                3,
                Some(zone_rule(WhenUnsatisfiable::ScheduleAnyway)),
            )));
            let desired = deployment_for(Some(&cluster(
                3,
                Some(zone_rule(WhenUnsatisfiable::DoNotSchedule)),
            )));
            assert!(deployment_needs_update(&current, &desired));
        }

        #[test]
        fn detects_a_constraint_being_removed() {
            // `spread: []` must be seen as a change, or the opt-out never takes.
            let current = deployment_for(Some(&cluster(3, None)));
            let desired = deployment_for(Some(&cluster(
                3,
                Some(PlacementConfig {
                    spread: Some(vec![]),
                }),
            )));
            assert!(deployment_needs_update(&current, &desired));
        }

        #[test]
        fn detects_stale_pod_template_labels() {
            let desired = deployment_for(Some(&cluster(3, None)));
            let mut current = desired.clone();
            current
                .spec
                .as_mut()
                .unwrap()
                .template
                .metadata
                .as_mut()
                .unwrap()
                .labels
                .as_mut()
                .unwrap()
                .remove("bindy.firestoned.io/cluster");
            assert!(
                deployment_needs_update(&current, &desired),
                "a Deployment missing the cluster Pod label must be reconciled"
            );
        }

        #[test]
        fn reports_no_update_when_nothing_changed() {
            // Guards against a hot-patch loop: if this ever returns true for an
            // unchanged pair, the operator rewrites the Deployment on every
            // reconcile and rolls the DNS pods every five minutes.
            let c = cluster(3, Some(zone_rule(WhenUnsatisfiable::DoNotSchedule)));
            let current = deployment_for(Some(&c));
            let desired = deployment_for(Some(&c));
            assert!(!deployment_needs_update(&current, &desired));
        }

        // ---------------- build_placement_patch ----------------

        #[test]
        fn patch_replaces_rather_than_merges_the_constraint_list() {
            // topologySpreadConstraints has patchStrategy=merge with
            // patchMergeKey=topologyKey. Without the `$patch: replace`
            // directive, a strategic merge patch MERGES by key and a removed
            // constraint survives on the live Deployment.
            let desired = deployment_for(Some(&cluster(3, None)));
            let patch = build_placement_patch(&desired);
            let list = patch["topologySpreadConstraints"].as_array().unwrap();

            assert_eq!(
                list[0],
                serde_json::json!({"$patch": "replace"}),
                "the replace directive must be the first element"
            );
            assert_eq!(list.len(), 2, "directive + one generated constraint");
            assert_eq!(
                list[1]["topologyKey"].as_str(),
                Some("topology.kubernetes.io/zone")
            );
        }

        #[test]
        fn patch_nulls_the_field_when_no_constraints_are_desired() {
            // This is the removal path. Sending an empty list would leave the
            // field present-but-empty; only an explicit null deletes it.
            let desired = deployment_for(Some(&cluster(
                3,
                Some(PlacementConfig {
                    spread: Some(vec![]),
                }),
            )));
            let patch = build_placement_patch(&desired);
            assert!(
                patch["topologySpreadConstraints"].is_null(),
                "removal must send null, got {}",
                patch["topologySpreadConstraints"]
            );
        }

        #[test]
        fn patch_carries_every_rule_in_order() {
            let mut config = zone_rule(WhenUnsatisfiable::DoNotSchedule);
            config.spread.as_mut().unwrap().push(SpreadRule {
                topology_key: "kubernetes.io/hostname".into(),
                max_skew: Some(1),
                when_unsatisfiable: Some(WhenUnsatisfiable::ScheduleAnyway),
                scope: None,
                min_domains: None,
                node_affinity_policy: None,
                node_taints_policy: None,
            });

            let desired = deployment_for(Some(&cluster(3, Some(config))));
            let list = build_placement_patch(&desired)["topologySpreadConstraints"]
                .as_array()
                .unwrap()
                .clone();

            assert_eq!(list.len(), 3, "directive + two rules");
            assert_eq!(
                list[1]["topologyKey"].as_str(),
                Some("topology.kubernetes.io/zone")
            );
            assert_eq!(
                list[2]["topologyKey"].as_str(),
                Some("kubernetes.io/hostname")
            );
        }

        // ---------------- reconcile short-circuit ----------------

        #[test]
        fn label_check_passes_for_a_freshly_built_deployment() {
            let inst = instance("my-dns-primary-0", "my-dns");
            let deployment = deployment_for(Some(&cluster(3, None)));
            assert!(deployment_labels_are_current(
                &deployment,
                "my-dns-primary-0",
                &inst
            ));
        }

        #[test]
        fn label_check_fails_when_the_pod_template_predates_the_feature() {
            // THE upgrade regression. Metadata labels are correct (they never
            // changed), only the Pod template lacks the cluster label. Checking
            // metadata alone would skip this Deployment forever.
            let inst = instance("my-dns-primary-0", "my-dns");
            let mut deployment = deployment_for(Some(&cluster(3, None)));
            deployment
                .spec
                .as_mut()
                .unwrap()
                .template
                .metadata
                .as_mut()
                .unwrap()
                .labels
                .as_mut()
                .unwrap()
                .remove("bindy.firestoned.io/cluster");

            assert!(
                !deployment_labels_are_current(&deployment, "my-dns-primary-0", &inst),
                "stale Pod template labels must force reconciliation"
            );
        }

        #[test]
        fn label_check_tolerates_foreign_labels() {
            // Other controllers, kubectl and Helm add labels of their own; the
            // check is a subset test, not equality.
            let inst = instance("my-dns-primary-0", "my-dns");
            let mut deployment = deployment_for(Some(&cluster(3, None)));
            for target in [
                deployment.metadata.labels.as_mut().unwrap(),
                deployment
                    .spec
                    .as_mut()
                    .unwrap()
                    .template
                    .metadata
                    .as_mut()
                    .unwrap()
                    .labels
                    .as_mut()
                    .unwrap(),
            ] {
                target.insert("argocd.argoproj.io/instance".into(), "someapp".into());
            }
            assert!(deployment_labels_are_current(
                &deployment,
                "my-dns-primary-0",
                &inst
            ));
        }

        #[test]
        fn label_check_fails_when_a_deployment_has_no_labels_at_all() {
            let inst = instance("my-dns-primary-0", "my-dns");
            let mut deployment = deployment_for(Some(&cluster(3, None)));
            deployment.metadata.labels = None;
            assert!(!deployment_labels_are_current(
                &deployment,
                "my-dns-primary-0",
                &inst
            ));
        }
    }

    // ------------------------------------------------------------------
    // Config rollout: a change in the rendered BIND config must reach the
    // running pods, whether it comes from a spec edit or an operator
    // upgrade that renders differently. The ConfigMap is written when its
    // content differs, and its hash on the pod template rolls the pods.
    // ------------------------------------------------------------------
    mod config_rollout {
        use crate::bind9_resources::{
            build_cluster_configmap, build_deployment, configmap_data_hash, stamp_config_hash,
            CONFIG_HASH_ANNOTATION,
        };
        use crate::bind9instance::resources::{
            config_drifted, deployment_needs_update_for_test as deployment_needs_update,
            desired_configmap_for_instance,
        };
        use crate::crd::{
            Bind9Cluster, Bind9ClusterCommonSpec, Bind9ClusterSpec, Bind9Instance,
            Bind9InstanceSpec, ConfigMapRefs, ServerRole,
        };
        use k8s_openapi::api::core::v1::ConfigMap;
        use kube::api::ObjectMeta;
        use std::collections::BTreeMap;

        fn instance(name: &str, cluster_ref: &str) -> Bind9Instance {
            #[allow(deprecated)]
            Bind9Instance {
                metadata: ObjectMeta {
                    name: Some(name.into()),
                    namespace: Some("dns".into()),
                    uid: Some("test-instance-uid".into()),
                    ..Default::default()
                },
                spec: Bind9InstanceSpec {
                    cluster_ref: cluster_ref.to_string(),
                    role: ServerRole::Primary,
                    replicas: Some(1),
                    version: Some("9.18".into()),
                    image: None,
                    config_map_refs: None,
                    config: None,
                    primary_servers: None,
                    volumes: None,
                    volume_mounts: None,
                    rndc_secret_ref: None,
                    rndc_key: None,
                    storage: None,
                    placement: None,
                    bindcar_config: None,
                },
                status: None,
            }
        }

        fn cluster() -> Bind9Cluster {
            let mut c = Bind9Cluster::new(
                "my-dns",
                Bind9ClusterSpec {
                    common: Bind9ClusterCommonSpec {
                        version: Some("9.18".into()),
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
            );
            c.metadata.namespace = Some("dns".into());
            c
        }

        fn cm(data: &[(&str, &str)]) -> ConfigMap {
            ConfigMap {
                data: Some(
                    data.iter()
                        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                        .collect::<BTreeMap<_, _>>(),
                ),
                ..Default::default()
            }
        }

        #[test]
        fn hash_is_deterministic_and_follows_content() {
            let a = cm(&[("named.conf", "a"), ("named.conf.options", "b")]);
            let same = cm(&[("named.conf.options", "b"), ("named.conf", "a")]);
            let other = cm(&[("named.conf", "a"), ("named.conf.options", "c")]);
            let moved = cm(&[("named.conf", "ab"), ("named.conf.options", "")]);
            assert_eq!(configmap_data_hash(&a), configmap_data_hash(&same));
            assert_ne!(configmap_data_hash(&a), configmap_data_hash(&other));
            assert_ne!(
                configmap_data_hash(&a),
                configmap_data_hash(&moved),
                "a byte moving between files is a different config"
            );
        }

        /// A cluster-managed instance mounts the cluster's shared ConfigMap,
        /// so that is the one it must keep current, rendered exactly as the
        /// cluster reconciler renders it.
        #[test]
        fn a_managed_instance_wants_the_clusters_shared_configmap() {
            let c = cluster();
            let desired = desired_configmap_for_instance(
                "my-dns-primary-0",
                "dns",
                &instance("my-dns-primary-0", "my-dns"),
                Some(&c),
            )
            .expect("renders")
            .expect("a managed instance has a ConfigMap to keep current");
            let expected = build_cluster_configmap("my-dns", "dns", &c).expect("renders");
            assert_eq!(desired.metadata.name.as_deref(), Some("my-dns-config"));
            assert_eq!(desired.data, expected.data);
        }

        #[test]
        fn a_standalone_instance_wants_its_own_configmap() {
            let desired =
                desired_configmap_for_instance("solo", "dns", &instance("solo", ""), None)
                    .expect("renders")
                    .expect("a standalone instance has its own ConfigMap");
            assert_eq!(desired.metadata.name.as_deref(), Some("solo-config"));
        }

        /// Custom configMapRefs replace the generated config: nothing to
        /// write, nothing to hash.
        #[test]
        fn custom_configmaps_are_left_alone() {
            let mut c = cluster();
            c.spec.common.config_map_refs = Some(ConfigMapRefs {
                named_conf: Some("mine".into()),
                named_conf_options: None,
                named_conf_zones: None,
            });
            let desired = desired_configmap_for_instance(
                "my-dns-primary-0",
                "dns",
                &instance("my-dns-primary-0", "my-dns"),
                Some(&c),
            )
            .expect("renders");
            assert!(desired.is_none());
        }

        /// The instance reconciler skips its resource step when nothing
        /// looks changed. A ConfigMap whose content differs from what bindy
        /// renders (an operator upgrade), or pods stamped with another hash,
        /// must count as a change, or the fix never runs.
        #[test]
        fn config_drift_is_detected_from_content_and_hash() {
            let inst = instance("my-dns-primary-0", "my-dns");
            let c = cluster();
            let desired =
                desired_configmap_for_instance("my-dns-primary-0", "dns", &inst, Some(&c))
                    .expect("renders")
                    .expect("managed");
            let hash = configmap_data_hash(&desired);
            let mut deployment =
                build_deployment("my-dns-primary-0", "dns", &inst, Some(&c), None, "k")
                    .expect("build_deployment");
            stamp_config_hash(&mut deployment, &hash);

            // Everything current: no drift.
            assert!(!config_drifted(
                Some(&desired),
                Some(&deployment),
                Some(&desired)
            ));

            // The ConfigMap's content is stale (rendered by an older operator).
            let stale = cm(&[("named.conf.options", "options { };")]);
            assert!(config_drifted(
                Some(&stale),
                Some(&deployment),
                Some(&desired)
            ));

            // Pods carry no hash yet, or an older one.
            let unstamped = build_deployment("my-dns-primary-0", "dns", &inst, Some(&c), None, "k")
                .expect("build_deployment");
            assert!(config_drifted(
                Some(&desired),
                Some(&unstamped),
                Some(&desired)
            ));

            // Nothing generated to keep current: never drift.
            assert!(!config_drifted(Some(&stale), Some(&unstamped), None));
        }

        #[test]
        fn a_changed_config_hash_rolls_the_deployment() {
            let inst = instance("my-dns-primary-0", "my-dns");
            let c = cluster();
            let mut current =
                build_deployment("my-dns-primary-0", "dns", &inst, Some(&c), None, "k")
                    .expect("build_deployment");
            let mut desired = current.clone();
            stamp_config_hash(&mut current, "old");
            stamp_config_hash(&mut desired, "new");
            assert_eq!(
                desired
                    .spec
                    .as_ref()
                    .and_then(|s| s.template.metadata.as_ref())
                    .and_then(|m| m.annotations.as_ref())
                    .and_then(|a| a.get(CONFIG_HASH_ANNOTATION))
                    .map(String::as_str),
                Some("new")
            );
            assert!(deployment_needs_update(&current, &desired));

            stamp_config_hash(&mut current, "new");
            assert!(
                !deployment_needs_update(&current, &desired),
                "same hash, nothing to roll"
            );
        }
    }

    // ------------------------------------------------------------------
    // Volume convergence: a Deployment created before signing was enabled
    // must gain the DNSSEC key volume when it is. The update path patched
    // only the API container, labels and placement, so it never did, and
    // BIND (now pointed at the key directory) had nowhere to keep keys.
    // ------------------------------------------------------------------
    mod volume_convergence {
        use crate::bind9_resources::build_deployment;
        use crate::bind9instance::resources::{
            build_init_containers_patch_for_test as build_init_containers_patch,
            build_volumes_patch_for_test as build_volumes_patch,
            deployment_needs_update_for_test as deployment_needs_update,
        };
        use crate::crd::{
            Bind9Cluster, Bind9ClusterCommonSpec, Bind9ClusterSpec, Bind9Config, Bind9Instance,
            Bind9InstanceSpec, DNSSECConfig, DNSSECSigningConfig, ServerRole,
        };
        use kube::api::ObjectMeta;

        fn instance() -> Bind9Instance {
            #[allow(deprecated)]
            Bind9Instance {
                metadata: ObjectMeta {
                    name: Some("my-dns-primary-0".into()),
                    namespace: Some("dns".into()),
                    uid: Some("test-instance-uid".into()),
                    ..Default::default()
                },
                spec: Bind9InstanceSpec {
                    cluster_ref: "my-dns".to_string(),
                    role: ServerRole::Primary,
                    replicas: Some(1),
                    version: Some("9.18".into()),
                    image: None,
                    config_map_refs: None,
                    config: None,
                    primary_servers: None,
                    volumes: None,
                    volume_mounts: None,
                    rndc_secret_ref: None,
                    rndc_key: None,
                    storage: None,
                    placement: None,
                    bindcar_config: None,
                },
                status: None,
            }
        }

        fn cluster(signing: bool) -> Bind9Cluster {
            let global = signing.then(|| Bind9Config {
                rate_limit: None,
                recursion: None,
                allow_query: None,
                allow_transfer: None,
                dnssec: Some(DNSSECConfig {
                    validation: Some(true),
                    signing: Some(DNSSECSigningConfig {
                        enabled: true,
                        policy: Some("core-dns".into()),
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
            });
            Bind9Cluster::new(
                "my-dns",
                Bind9ClusterSpec {
                    common: Bind9ClusterCommonSpec {
                        version: Some("9.18".into()),
                        primary: None,
                        secondary: None,
                        image: None,
                        config_map_refs: None,
                        global,
                        rndc_secret_refs: None,
                        acls: None,
                        volumes: None,
                        volume_mounts: None,
                    },
                },
            )
        }

        #[test]
        fn enabling_signing_on_an_existing_deployment_needs_an_update() {
            let inst = instance();
            let current = build_deployment(
                "my-dns-primary-0",
                "dns",
                &inst,
                Some(&cluster(false)),
                None,
                "k",
            )
            .expect("build_deployment");
            let desired = build_deployment(
                "my-dns-primary-0",
                "dns",
                &inst,
                Some(&cluster(true)),
                None,
                "k",
            )
            .expect("build_deployment");
            assert!(
                deployment_needs_update(&current, &desired),
                "a missing DNSSEC key volume must count as a change"
            );
            assert!(
                !deployment_needs_update(&desired, &desired),
                "an identical Deployment needs nothing"
            );
        }

        #[test]
        fn the_patch_carries_the_key_volume_and_the_bind9_mount() {
            let desired = build_deployment(
                "my-dns-primary-0",
                "dns",
                &instance(),
                Some(&cluster(true)),
                None,
                "k",
            )
            .expect("build_deployment");
            let (volumes, mounts) = build_volumes_patch(&desired);
            let volumes = volumes.to_string();
            let mounts = mounts.to_string();
            assert!(volumes.contains("\"dnssec-keys\""), "volumes: {volumes}");
            assert!(
                volumes.contains("\"$patch\":\"replace\""),
                "volumes replace, so stale ones go: {volumes}"
            );
            assert!(mounts.contains("/var/cache/bind/keys"), "mounts: {mounts}");
            assert!(
                mounts.contains("\"$patch\":\"replace\""),
                "mounts: {mounts}"
            );
        }

        fn shared_keys_cluster() -> Bind9Cluster {
            let mut c = cluster(true);
            if let Some(signing) = c
                .spec
                .common
                .global
                .as_mut()
                .and_then(|g| g.dnssec.as_mut())
                .and_then(|d| d.signing.as_mut())
            {
                signing.keys_from = Some(crate::crd::DNSSECKeySource {
                    secret_ref: Some(crate::crd::SecretReference {
                        name: "bindy-dnssec-keys".into(),
                        namespace: None,
                    }),
                    persistent_volume: None,
                });
            }
            c
        }

        /// ADR-0012: switching a running cluster from generated to shared
        /// keys adds the init container, and the update path must deliver it.
        #[test]
        fn switching_to_shared_keys_patches_the_init_container() {
            let inst = instance();
            let current = build_deployment(
                "my-dns-primary-0",
                "dns",
                &inst,
                Some(&cluster(true)),
                None,
                "k",
            )
            .expect("build_deployment");
            let desired = build_deployment(
                "my-dns-primary-0",
                "dns",
                &inst,
                Some(&shared_keys_cluster()),
                None,
                "k",
            )
            .expect("build_deployment");
            assert!(deployment_needs_update(&current, &desired));
            assert!(
                deployment_needs_update(&desired, &current),
                "and back: dropping the init container is a change too"
            );
            assert!(!deployment_needs_update(&desired, &desired));

            let patch = build_init_containers_patch(&desired).to_string();
            assert!(patch.contains("\"$patch\":\"replace\""), "{patch}");
            assert!(patch.contains("dnssec-keys-init"), "{patch}");

            let cleared = build_init_containers_patch(&current).to_string();
            assert!(
                cleared.contains("\"$patch\":\"replace\"") && !cleared.contains("dnssec-keys-init"),
                "no init container renders a replace with nothing, removing a stale one: {cleared}"
            );
        }
    }

    // The zones-loaded readiness gate (ADR-0017) has to reach Deployments
    // created before it existed: an operator upgrade patches it in, which
    // rolls the pods once.
    mod readiness_gate_convergence {
        use crate::bind9_resources::build_deployment;
        use crate::bind9instance::resources::{
            build_readiness_gates_patch_for_test as build_readiness_gates_patch,
            deployment_needs_update_for_test as deployment_needs_update,
        };
        use crate::constants::ZONES_LOADED_CONDITION_TYPE;
        use crate::crd::{Bind9Instance, Bind9InstanceSpec, ServerRole};
        use k8s_openapi::api::apps::v1::Deployment;
        use kube::api::ObjectMeta;

        fn deployment() -> Deployment {
            #[allow(deprecated)]
            let inst = Bind9Instance {
                metadata: ObjectMeta {
                    name: Some("primary-0".into()),
                    namespace: Some("dns".into()),
                    uid: Some("test-instance-uid".into()),
                    ..Default::default()
                },
                spec: Bind9InstanceSpec {
                    cluster_ref: "my-dns".into(),
                    role: ServerRole::Primary,
                    replicas: Some(1),
                    version: Some("9.18".into()),
                    image: None,
                    config_map_refs: None,
                    config: None,
                    primary_servers: None,
                    volumes: None,
                    volume_mounts: None,
                    rndc_secret_ref: None,
                    rndc_key: None,
                    storage: None,
                    placement: None,
                    bindcar_config: None,
                },
                status: None,
            };
            build_deployment("primary-0", "dns", &inst, None, None, "rndc-key")
                .expect("build_deployment")
        }

        /// A Deployment built before the gate existed: same template, no
        /// `readinessGates`.
        fn pre_gate_deployment() -> Deployment {
            let mut current = deployment();
            if let Some(pod) = current
                .spec
                .as_mut()
                .and_then(|spec| spec.template.spec.as_mut())
            {
                pod.readiness_gates = None;
            }
            current
        }

        #[test]
        fn a_deployment_without_the_gate_needs_an_update() {
            assert!(deployment_needs_update(
                &pre_gate_deployment(),
                &deployment()
            ));
        }

        #[test]
        fn a_deployment_with_the_gate_is_up_to_date() {
            assert!(!deployment_needs_update(&deployment(), &deployment()));
        }

        #[test]
        fn the_patch_sets_exactly_the_zones_loaded_gate() {
            let patch = build_readiness_gates_patch(&deployment());
            let gates = patch.as_array().expect("readinessGates patch is a list");
            assert_eq!(gates.len(), 1, "{patch}");
            assert_eq!(gates[0]["conditionType"], ZONES_LOADED_CONDITION_TYPE);
        }
    }

    // ADR-0018: only a change under `spec.template` rolls the pods and is
    // staggered; a replica change is applied at once.
    mod rollout_change_classification {
        use crate::bind9_resources::build_deployment;
        use crate::bind9instance::resources::{
            build_deployment_patch_for_test as build_deployment_patch,
            build_scale_patch_for_test as build_scale_patch,
            deployment_change_for_test as deployment_change, DeploymentChange,
        };
        use crate::crd::{Bind9Instance, Bind9InstanceSpec, ServerRole};
        use k8s_openapi::api::apps::v1::Deployment;
        use kube::api::ObjectMeta;

        const SCALED_REPLICAS: i32 = 3;

        fn deployment() -> Deployment {
            #[allow(deprecated)]
            let inst = Bind9Instance {
                metadata: ObjectMeta {
                    name: Some("primary-0".into()),
                    namespace: Some("dns".into()),
                    uid: Some("test-instance-uid".into()),
                    ..Default::default()
                },
                spec: Bind9InstanceSpec {
                    cluster_ref: "my-dns".into(),
                    role: ServerRole::Primary,
                    replicas: Some(1),
                    version: Some("9.18".into()),
                    image: None,
                    config_map_refs: None,
                    config: None,
                    primary_servers: None,
                    volumes: None,
                    volume_mounts: None,
                    rndc_secret_ref: None,
                    rndc_key: None,
                    storage: None,
                    placement: None,
                    bindcar_config: None,
                },
                status: None,
            };
            build_deployment("primary-0", "dns", &inst, None, None, "rndc-key")
                .expect("build_deployment")
        }

        fn with_replicas(mut d: Deployment, replicas: i32) -> Deployment {
            if let Some(spec) = d.spec.as_mut() {
                spec.replicas = Some(replicas);
            }
            d
        }

        fn with_config_hash(mut d: Deployment, hash: &str) -> Deployment {
            crate::bind9_resources::stamp_config_hash(&mut d, hash);
            d
        }

        #[test]
        fn the_bindcar_env_patch_replaces_the_whole_list() {
            // Chaos suite: an env var removed from the cluster's bindcarConfig
            // stayed on every pod. A strategic merge of `env` merges entries by
            // name, so a removed entry survives; the drift check then saw a
            // difference on every operator start and sent a patch that changed
            // nothing. The env list is bindy's alone and must be replaced
            // whole, like the volumes and init containers.
            let patch = build_deployment_patch(&deployment());
            let containers = patch["spec"]["template"]["spec"]["containers"]
                .as_array()
                .expect("containers patch is a list");
            let api = containers
                .iter()
                .find(|c| c["name"] == crate::constants::CONTAINER_NAME_BINDCAR)
                .expect("the bindcar container is patched");
            let env = api["env"].as_array().expect("env patch is a list");
            assert_eq!(
                env.first(),
                Some(&serde_json::json!({"$patch": "replace"})),
                "env must be replaced whole: {env:?}"
            );
            assert!(
                env.iter().skip(1).all(|e| e.get("name").is_some()),
                "every other entry is an env var: {env:?}"
            );
        }

        /// A desired Deployment for an instance whose sidecar serves TLS.
        fn tls_deployment() -> Deployment {
            use crate::crd::{BindcarConfig, BindcarTlsConfig, CaBundleKeyRef, CaBundleSource};
            #[allow(deprecated)]
            let inst = Bind9Instance {
                metadata: ObjectMeta {
                    name: Some("primary-0".into()),
                    namespace: Some("dns".into()),
                    uid: Some("test-instance-uid".into()),
                    ..Default::default()
                },
                spec: Bind9InstanceSpec {
                    cluster_ref: "my-dns".into(),
                    role: ServerRole::Primary,
                    replicas: Some(1),
                    version: Some("9.18".into()),
                    image: None,
                    config_map_refs: None,
                    config: None,
                    primary_servers: None,
                    volumes: None,
                    volume_mounts: None,
                    rndc_secret_ref: None,
                    rndc_key: None,
                    storage: None,
                    placement: None,
                    bindcar_config: Some(BindcarConfig {
                        image: None,
                        image_pull_policy: None,
                        resources: None,
                        port: None,
                        service_spec: None,
                        log_level: None,
                        env_vars: None,
                        tls: Some(BindcarTlsConfig {
                            enabled: Some(true),
                            secret_name: Some("bindy-bindcar-tls".into()),
                            ca_bundle: Some(CaBundleSource {
                                config_map_ref: None,
                                secret_ref: Some(CaBundleKeyRef {
                                    name: "bindy-bindcar-tls".into(),
                                    key: Some("ca.crt".into()),
                                }),
                            }),
                            server_name: None,
                            reload_interval_seconds: None,
                        }),
                    }),
                },
                status: None,
            };
            build_deployment("primary-0", "dns", &inst, None, None, "rndc-key")
                .expect("build_deployment")
        }

        /// The bindcar container's fragment of a full Deployment patch.
        fn bindcar_patch(desired: &Deployment) -> serde_json::Value {
            let patch = build_deployment_patch(desired);
            patch["spec"]["template"]["spec"]["containers"]
                .as_array()
                .expect("containers patch is a list")
                .iter()
                .find(|c| c["name"] == crate::constants::CONTAINER_NAME_BINDCAR)
                .cloned()
                .expect("the bindcar container is patched")
        }

        #[test]
        fn enabling_tls_patches_the_bindcar_mount_and_https_probe() {
            // Live on core, 2027-01-01: enabling bindcarConfig.tls on a running
            // cluster patched the TLS env vars and the pod volume but not the
            // bindcar volumeMount or the readiness probe scheme. bindcar exited
            // ("failed to read TLS certificate ... No such file or directory")
            // and the rollout stalled. Every field bindy renders on the bindcar
            // container must reach an existing Deployment.
            let api = bindcar_patch(&tls_deployment());

            let mounts = api["volumeMounts"]
                .as_array()
                .expect("bindcar volumeMounts are patched");
            assert_eq!(
                mounts.first(),
                Some(&serde_json::json!({"$patch": "replace"})),
                "bindcar mounts must be replaced whole: {mounts:?}"
            );
            assert!(
                mounts.iter().any(|m| m["name"] == "bindcar-tls"
                    && m["mountPath"] == "/etc/bindcar/tls"
                    && m["readOnly"] == true),
                "the TLS key pair mount reaches the sidecar: {mounts:?}"
            );

            let probe = &api["readinessProbe"];
            assert_eq!(probe["httpGet"]["scheme"], "HTTPS", "{probe}");
            assert_eq!(
                probe["$patch"], "replace",
                "the probe is bindy's alone and replaced whole: {probe}"
            );
        }

        #[test]
        fn disabling_tls_drops_the_bindcar_mount_and_probes_over_http() {
            // The reverse: with TLS off again the mount must leave the pod
            // (a replace list, not a merge that keeps the old entry) and the
            // probe must go back to HTTP.
            let api = bindcar_patch(&deployment());
            let mounts = api["volumeMounts"]
                .as_array()
                .expect("bindcar volumeMounts are patched");
            assert!(
                mounts.iter().all(|m| m["name"] != "bindcar-tls"),
                "{mounts:?}"
            );
            assert_eq!(api["readinessProbe"]["httpGet"]["scheme"], "HTTP");
        }

        #[test]
        fn the_bindcar_ports_are_patched() {
            // bindcarConfig.port moves the listener and the probe together;
            // the container port has to follow on an existing Deployment too.
            let api = bindcar_patch(&deployment());
            let ports = api["ports"].as_array().expect("bindcar ports are patched");
            assert_eq!(
                ports.first(),
                Some(&serde_json::json!({"$patch": "replace"})),
                "{ports:?}"
            );
            assert!(
                ports
                    .iter()
                    .skip(1)
                    .all(|p| p.get("containerPort").is_some()),
                "{ports:?}"
            );
        }

        #[test]
        fn an_identical_deployment_is_no_change() {
            assert_eq!(
                deployment_change(&deployment(), &deployment()),
                DeploymentChange::None
            );
        }

        #[test]
        fn a_replica_change_alone_is_a_scale() {
            let desired = with_replicas(deployment(), SCALED_REPLICAS);
            assert_eq!(
                deployment_change(&deployment(), &desired),
                DeploymentChange::Scale
            );
        }

        #[test]
        fn a_config_hash_change_is_a_template_change() {
            let current = with_config_hash(deployment(), "old");
            let desired = with_config_hash(deployment(), "new");
            assert_eq!(
                deployment_change(&current, &desired),
                DeploymentChange::Template
            );
        }

        #[test]
        fn a_template_and_replica_change_together_is_a_template_change() {
            let current = with_config_hash(deployment(), "old");
            let desired = with_replicas(with_config_hash(deployment(), "new"), SCALED_REPLICAS);
            assert_eq!(
                deployment_change(&current, &desired),
                DeploymentChange::Template
            );
        }

        #[test]
        fn a_missing_readiness_gate_is_a_template_change() {
            let mut current = deployment();
            if let Some(pod) = current.spec.as_mut().and_then(|s| s.template.spec.as_mut()) {
                pod.readiness_gates = None;
            }
            assert_eq!(
                deployment_change(&current, &deployment()),
                DeploymentChange::Template
            );
        }

        /// While a template change is queued, a replica change still goes
        /// through, and its patch touches nothing that would roll the pods.
        #[test]
        fn the_scale_patch_carries_only_the_replicas() {
            let desired = with_replicas(deployment(), SCALED_REPLICAS);
            let patch = build_scale_patch(&desired);
            assert_eq!(patch["spec"]["replicas"], SCALED_REPLICAS);
            assert!(patch["spec"].get("template").is_none(), "{patch}");
            assert_eq!(
                patch["spec"].as_object().map(serde_json::Map::len),
                Some(1),
                "{patch}"
            );
        }

        #[test]
        fn the_full_patch_carries_the_template_and_the_replicas() {
            let desired = with_config_hash(with_replicas(deployment(), SCALED_REPLICAS), "new");
            let patch = build_deployment_patch(&desired);
            assert_eq!(patch["spec"]["replicas"], SCALED_REPLICAS);
            assert!(patch["spec"]["template"]["spec"]["containers"].is_array());
            assert_eq!(
                patch["spec"]["template"]["metadata"]["annotations"]
                    [crate::bind9_resources::CONFIG_HASH_ANNOTATION],
                "new"
            );
        }
    }

    // Regression for the v0.8.0-rc.6 rollout hot loop: a Deployment exactly
    // as the API server returned it (defaulted, `resources: {}` on every
    // container) must compare equal to what bindy renders from the same
    // instance and cluster. The fixtures are a sanitized capture of a live
    // object (names, namespace, Secret names and addresses replaced).
    mod live_api_server_shape {
        use crate::bind9_resources::{build_deployment, configmap_data_hash, stamp_config_hash};
        use crate::bind9instance::resources::{
            config_drifted, deployment_change_for_test as deployment_change,
            desired_configmap_for_instance, DeploymentChange,
        };
        use crate::crd::{Bind9Cluster, Bind9Instance};
        use k8s_openapi::api::apps::v1::Deployment;
        use k8s_openapi::api::core::v1::ConfigMap;
        use kube::ResourceExt;

        const LIVE_DEPLOYMENT: &str = include_str!("testdata/live_deployment.json");
        const LIVE_INSTANCE: &str = include_str!("testdata/live_instance.json");
        const LIVE_CLUSTER: &str = include_str!("testdata/live_cluster.json");
        const LIVE_CONFIGMAP: &str = include_str!("testdata/live_configmap.json");

        /// The RNDC Secret name bindy resolves for an instance with no
        /// `rndcKey` / `rndcSecretRef`: `{name}-rndc-key`.
        fn default_rndc_secret_name(instance: &Bind9Instance) -> String {
            format!("{}-rndc-key", instance.name_any())
        }

        struct Live {
            deployment: Deployment,
            instance: Bind9Instance,
            cluster: Bind9Cluster,
            configmap: ConfigMap,
        }

        fn live() -> Live {
            Live {
                deployment: serde_json::from_str(LIVE_DEPLOYMENT).expect("live Deployment"),
                instance: serde_json::from_str(LIVE_INSTANCE).expect("live Bind9Instance"),
                cluster: serde_json::from_str(LIVE_CLUSTER).expect("live Bind9Cluster"),
                configmap: serde_json::from_str(LIVE_CONFIGMAP).expect("live ConfigMap"),
            }
        }

        /// The ConfigMap bindy renders for the live instance.
        fn rendered_configmap(live: &Live) -> Option<ConfigMap> {
            let name = live.instance.name_any();
            let namespace = live.instance.namespace().expect("namespaced");
            desired_configmap_for_instance(&name, &namespace, &live.instance, Some(&live.cluster))
                .expect("renders")
        }

        /// The Deployment bindy renders for the live instance, stamped with
        /// the hash of the ConfigMap it renders, exactly as
        /// `create_or_update_deployment` builds it.
        fn desired(live: &Live) -> Deployment {
            let configmap = rendered_configmap(live)
                .expect("cluster-managed instances render the cluster ConfigMap");
            let mut deployment = build_deployment(
                &live.instance.name_any(),
                &live.instance.namespace().expect("namespaced"),
                &live.instance,
                Some(&live.cluster),
                None,
                &default_rndc_secret_name(&live.instance),
            )
            .expect("build_deployment");
            stamp_config_hash(&mut deployment, &configmap_data_hash(&configmap));
            deployment
        }

        /// The fixtures describe one consistent state: the ConfigMap is what
        /// bindy renders and the pods carry its hash, so the test below
        /// isolates the pod-template comparison.
        #[test]
        fn the_fixture_config_is_what_bindy_renders() {
            let live = live();
            assert!(!config_drifted(
                Some(&live.configmap),
                Some(&live.deployment),
                rendered_configmap(&live).as_ref()
            ));
        }

        /// The rc.6 bug: `resources: {}` on the live bindcar container never
        /// equalled the `None` bindy renders, so every reconcile classified a
        /// pod-template change and the rollout queue spun.
        #[test]
        fn a_live_deployment_bindy_rendered_is_up_to_date() {
            let live = live();
            assert_eq!(
                deployment_change(&live.deployment, &desired(&live)),
                DeploymentChange::None
            );
        }
    }

    /// Finalizer cleanup deletes only the RNDC Secret the operator generated:
    /// never a user's `secretRef` Secret, even one that happens to carry the
    /// default name, and never a Secret the pods do not mount.
    mod generated_rndc_secret_to_delete {
        use crate::bind9instance::resources::generated_rndc_secret;
        use crate::crd::RndcKeyConfig;
        use serde_json::json;

        fn config(value: serde_json::Value) -> RndcKeyConfig {
            serde_json::from_value(value).expect("valid RndcKeyConfig")
        }

        #[test]
        fn a_generated_key_is_deleted() {
            let rndc = config(json!({}));

            assert_eq!(
                generated_rndc_secret("dns", Some("dns-rndc-key"), &rndc),
                Some("dns-rndc-key".to_string())
            );
        }

        #[test]
        fn a_generated_key_is_deleted_when_the_deployment_is_gone() {
            let rndc = config(json!({}));

            assert_eq!(
                generated_rndc_secret("dns", None, &rndc),
                Some("dns-rndc-key".to_string())
            );
        }

        #[test]
        fn a_secret_ref_is_never_deleted_even_with_the_default_name() {
            let rndc = config(json!({"secretRef": {"name": "dns-rndc-key"}}));

            assert_eq!(
                generated_rndc_secret("dns", Some("dns-rndc-key"), &rndc),
                None
            );
            assert_eq!(generated_rndc_secret("dns", None, &rndc), None);
        }

        #[test]
        fn an_inline_secret_is_left_to_garbage_collection() {
            let rndc = config(json!({"secret": {"metadata": {"name": "inline-key"}}}));

            assert_eq!(
                generated_rndc_secret("dns", Some("inline-key"), &rndc),
                None
            );
        }

        #[test]
        fn a_key_chosen_at_cluster_level_is_not_the_instance_default() {
            // The pods mount a cluster-level secretRef; the instance has no
            // RNDC config of its own.
            let rndc = config(json!({}));

            assert_eq!(
                generated_rndc_secret("dns", Some("bindy-shared-rndc"), &rndc),
                None
            );
        }
    }

    /// The drift check must look for exactly the children the writer
    /// creates and the Deployment mounts (B3, B8).
    mod drift_names_agree_with_writer {
        use crate::bind9_resources::{build_deployment, rndc_secret_name_from_deployment};
        use crate::bind9instance::resources::{
            desired_configmap_for_instance, drift_child_names, resolve_full_rndc_config,
        };
        use crate::crd::{Bind9Cluster, Bind9Instance};
        use crate::labels::BINDY_MANAGED_BY_LABEL;

        fn instance(name: &str, cluster_ref: &str, managed: bool) -> Bind9Instance {
            let mut labels = serde_json::Map::new();
            if managed {
                labels.insert(
                    BINDY_MANAGED_BY_LABEL.to_string(),
                    serde_json::json!("Bind9Cluster"),
                );
            }
            serde_json::from_value(serde_json::json!({
                "apiVersion": "bindy.firestoned.io/v1beta1",
                "kind": "Bind9Instance",
                "metadata": {
                    "name": name,
                    "namespace": "dns",
                    "uid": "uid-1",
                    "labels": labels,
                },
                "spec": {
                    "clusterRef": cluster_ref,
                    "role": "primary",
                    "rndcKey": { "secretRef": { "name": "bindy-corp-rndc" } },
                },
            }))
            .expect("test Bind9Instance must deserialize")
        }

        fn cluster() -> Bind9Cluster {
            serde_json::from_value(serde_json::json!({
                "apiVersion": "bindy.firestoned.io/v1beta1",
                "kind": "Bind9Cluster",
                "metadata": { "name": "prod", "namespace": "dns", "uid": "c-uid" },
                "spec": {},
            }))
            .expect("test Bind9Cluster must deserialize")
        }

        fn assert_agree(inst: &Bind9Instance, cluster: Option<&Bind9Cluster>) {
            let name = inst.metadata.name.clone().expect("name");
            let rndc = resolve_full_rndc_config(inst, cluster);
            let names = drift_child_names(&name, inst, &rndc);

            if let Some(cm) =
                desired_configmap_for_instance(&name, "dns", inst, cluster).expect("renders")
            {
                assert_eq!(cm.metadata.name.as_deref(), Some(names.configmap.as_str()));
            }

            let deployment =
                build_deployment(&name, "dns", inst, cluster, None, &names.rndc_secret)
                    .expect("build");
            // ADR-0023: the secretRef is mirrored into {name}-rndc-key, and
            // that mirror is what the pods mount.
            let mirror = format!("{name}-rndc-key");
            assert_eq!(
                rndc_secret_name_from_deployment(&deployment).as_deref(),
                Some(mirror.as_str()),
                "the mirror is mounted, not the referenced Secret"
            );
            assert_eq!(names.rndc_secret, mirror);
            let mounted_cm = deployment
                .spec
                .and_then(|s| s.template.spec)
                .and_then(|s| s.volumes)
                .and_then(|v| v.into_iter().find(|v| v.name == "config"))
                .and_then(|v| v.config_map)
                .map(|cm| cm.name);
            assert_eq!(mounted_cm.as_deref(), Some(names.configmap.as_str()));
        }

        #[test]
        fn a_managed_instance() {
            let c = cluster();
            assert_agree(&instance("prod-primary-0", "prod", true), Some(&c));
        }

        #[test]
        fn a_user_created_instance_with_a_cluster_ref() {
            // No managed-by label, but a clusterRef: the writer mounts and
            // renders `prod-config`, so the drift check must look there.
            let c = cluster();
            let inst = instance("hand-made", "prod", false);
            assert_agree(&inst, Some(&c));
            let rndc = resolve_full_rndc_config(&inst, Some(&c));
            assert_eq!(
                drift_child_names("hand-made", &inst, &rndc).configmap,
                "prod-config"
            );
        }

        #[test]
        fn a_standalone_instance() {
            assert_agree(&instance("solo", "", false), None);
        }
    }
}
