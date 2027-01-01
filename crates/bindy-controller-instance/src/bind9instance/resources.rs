// Copyright (c) 2025 Erick Bourgeois, firestoned
// SPDX-License-Identifier: Apache-2.0

//! Kubernetes resource lifecycle management for `Bind9Instance` resources.
//!
//! This module handles creating, updating, and deleting all Kubernetes resources
//! needed to run a BIND9 DNS server (`ConfigMap`, Deployment, Service, etc.).

#[allow(clippy::wildcard_imports)]
use super::types::*;

use super::cluster_helpers::parent_or_none;
use super::template_drift::{
    env_equivalent, list_equivalent, map_equivalent, pull_policy_equivalent, resources_equivalent,
};
use crate::bind9::Bind9Manager;
use crate::bind9_resources::{
    build_cluster_configmap, build_configmap, build_deployment, build_service,
    build_service_account, controller_owner_reference, default_rndc_secret_name,
    instance_configmap_name, resolve_bindcar_config, rndc_secret_name,
};
use crate::rollout::{
    rollout_queued, InstanceId, PatchOutcome, RolloutDecision, RolloutGate, RolloutStatus,
    TemplateStart,
};
use anyhow::Context as _;
use bindy_controller_sdk::audit::{Actor, AuditReason, SecretApi, SecretPurpose, SecretUse};
use bindy_controller_sdk::resources::{create_or_apply, delete_if_present};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;

/// Resolve RNDC configuration from instance and cluster levels.
///
/// Applies the precedence order: Instance > Role > deprecated instance
/// `rndcSecretRef` > Default. RNDC keys have no cluster-wide (global) level.
///
/// # Arguments
///
/// * `instance` - The `Bind9Instance` being reconciled
/// * `cluster` - Optional `Bind9Cluster` (namespace-scoped) whose role block
///   for the instance's role may set `rndcKey`
///
/// # Returns
///
/// Resolved `RndcKeyConfig` with highest-precedence configuration applied.
pub(crate) fn resolve_full_rndc_config(
    instance: &Bind9Instance,
    cluster: Option<&Bind9Cluster>,
) -> crate::crd::RndcKeyConfig {
    use super::config::resolve_rndc_config;

    let instance_config = instance.spec.rndc_key.as_ref();
    let role_config = cluster.and_then(|c| c.spec.common.role_rndc_key(instance.spec.role));

    // The deprecated field only applies when neither new field is present
    #[allow(deprecated)]
    let deprecated_instance_ref = instance.spec.rndc_secret_ref.as_ref();

    resolve_rndc_config(instance_config, role_config, deprecated_instance_ref)
}

/// What [`create_or_update_resources`] applied, for the status update.
pub(super) struct AppliedResources {
    /// The instance's `Bind9Cluster`, if it has one in its namespace
    pub cluster: Option<Bind9Cluster>,
    /// The instance's `ClusterBind9Provider`, if `clusterRef` names one
    pub cluster_provider: Option<crate::crd::ClusterBind9Provider>,
    /// The RNDC Secret, when auto-rotation is on (for the rotation status)
    pub secret: Option<Secret>,
    /// Whether a pod-template change is queued behind another rollout
    /// (ADR-0018)
    pub rollout: RolloutStatus,
}

/// Create or update every resource of a `Bind9Instance`: ServiceAccount,
/// RNDC Secret, ConfigMap, Deployment (its pod-template changes staggered
/// through `gate`, ADR-0018) and Service.
///
/// # Errors
/// Returns an error if a user-supplied pod shape is rejected, the rendered
/// configuration is invalid, or an API call fails.
#[allow(clippy::too_many_lines)] // Function orchestrates multiple resource creation steps
pub(super) async fn create_or_update_resources(
    client: &Client,
    namespace: &str,
    name: &str,
    instance: &Bind9Instance,
    gate: &RolloutGate<'_>,
) -> Result<AppliedResources> {
    debug!(
        namespace = %namespace,
        name = %name,
        "Creating or updating Kubernetes resources"
    );

    // Fetch the Bind9Cluster (namespace-scoped) if referenced. Only a 404
    // means "no such parent": any other error fails the reconcile, so a
    // transient API error never builds the Deployment without the cluster's
    // image, version, RNDC key or volumes (and rolls the pods onto it).
    let cluster = if instance.spec.cluster_ref.is_empty() {
        debug!("No cluster reference, proceeding with standalone instance");
        None
    } else {
        debug!(cluster_ref = %instance.spec.cluster_ref, "Fetching Bind9Cluster");
        let cluster_api: Api<Bind9Cluster> = Api::namespaced(client.clone(), namespace);
        let cluster = parent_or_none(
            cluster_api
                .get(&instance.spec.cluster_ref)
                .await
                .map_err(anyhow::Error::from),
        )
        .with_context(|| {
            format!(
                "Failed to fetch Bind9Cluster {}/{}",
                namespace, instance.spec.cluster_ref
            )
        })?;
        if cluster.is_some() {
            info!(
                "Found Bind9Cluster: {}/{}",
                namespace, instance.spec.cluster_ref
            );
        }
        cluster
    };

    // Fetch the ClusterBind9Provider (cluster-scoped) if no namespace-scoped cluster was found
    let cluster_provider = if cluster.is_none() && !instance.spec.cluster_ref.is_empty() {
        debug!(cluster_ref = %instance.spec.cluster_ref, "Fetching ClusterBind9Provider");
        let cluster_provider_api: Api<crate::crd::ClusterBind9Provider> = Api::all(client.clone());
        let provider = parent_or_none(
            cluster_provider_api
                .get(&instance.spec.cluster_ref)
                .await
                .map_err(anyhow::Error::from),
        )
        .with_context(|| {
            format!(
                "Failed to fetch ClusterBind9Provider {}",
                instance.spec.cluster_ref
            )
        })?;
        match provider.as_ref() {
            Some(_) => info!("Found ClusterBind9Provider: {}", instance.spec.cluster_ref),
            None => warn!(
                "clusterRef {} names neither a Bind9Cluster in {} nor a ClusterBind9Provider. Proceeding with instance-only config.",
                instance.spec.cluster_ref, namespace
            ),
        }
        provider
    } else {
        None
    };

    // F-001 mitigation: validate every user-supplied volume / volumeMount that
    // would flow into the managed Pod spec, refusing the reconcile if any
    // entry violates the allow-list in `crate::safe_volume`. Validate the
    // instance-level fields and any inherited cluster-level fields.
    validate_user_pod_shape(instance, cluster.as_ref(), cluster_provider.as_ref())
        .context("user-supplied Pod shape rejected")?;

    // Resolve RNDC configuration with proper precedence
    let rndc_config = resolve_full_rndc_config(instance, cluster.as_ref());
    validate_rndc_secret_ref(name, &rndc_config).context("rndcKey.secretRef rejected")?;
    debug!(
        "Resolved RNDC config: auto_rotate={}, rotate_after={}",
        rndc_config.auto_rotate, rndc_config.rotate_after
    );

    // 1. Create/update ServiceAccount (must be first, as deployment will reference it)
    debug!("Step 1: Creating/updating ServiceAccount");
    create_or_update_service_account(client, namespace).await?;

    // 2. Create/update RNDC Secret with rotation support (must be before deployment, as it will be mounted)
    debug!("Step 2: Creating/updating RNDC Secret with rotation support");
    let secret_name =
        create_or_update_rndc_secret_with_config(client, namespace, instance, &rndc_config).await?;

    // Fetch the Secret for rotation status updates (only if rotation is
    // enabled; a secretRef mirror is never rotated, ADR-0023)
    // Annotations only, so metadata only: no key read (ADR-0024).
    let secret = if rndc_config.auto_rotate && rndc_config.secret_ref.is_none() {
        SecretApi::namespaced(client.clone(), namespace, Actor::Bind9Instance)
            .get_metadata_opt(&secret_name)
            .await
            .ok()
            .flatten()
            .map(|meta| Secret {
                metadata: meta.metadata,
                ..Default::default()
            })
    } else {
        None
    };

    // 3. Create/update ConfigMap
    debug!("Step 3: Creating/updating ConfigMap");
    let config_hash =
        create_or_update_configmap(client, namespace, name, instance, cluster.as_ref()).await?;

    // 4. Create/update Deployment (mounts the resolved RNDC Secret; its pod
    // template carries the config hash, so a config change rolls the pods)
    debug!("Step 4: Creating/updating Deployment");
    let rollout = create_or_update_deployment(
        client,
        namespace,
        name,
        instance,
        cluster.as_ref(),
        cluster_provider.as_ref(),
        &secret_name,
        config_hash.as_deref(),
        gate,
    )
    .await?;

    // 5. Create/update Service
    debug!("Step 5: Creating/updating Service");
    create_or_update_service(
        client,
        namespace,
        name,
        instance,
        cluster.as_ref(),
        cluster_provider.as_ref(),
    )
    .await?;

    debug!("Successfully created/updated all resources");
    Ok(AppliedResources {
        cluster,
        cluster_provider,
        secret,
        rollout,
    })
}

/// Create or update the `ServiceAccount` for BIND9 pods
async fn create_or_update_service_account(client: &Client, namespace: &str) -> Result<()> {
    let service_account = build_service_account(namespace);
    create_or_apply(
        client,
        namespace,
        &service_account,
        crate::constants::CONTROLLER_FIELD_MANAGER,
    )
    .await
}

/// Data keys every operator-managed RNDC `Secret` must contain.
const RNDC_SECRET_REQUIRED_KEYS: [&str; 3] = ["key-name", "algorithm", "secret"];

/// Action to take for an existing RNDC `Secret`, decided by
/// [`evaluate_existing_rndc_secret`].
#[derive(Debug, PartialEq, Eq)]
pub(super) enum RndcSecretAction {
    /// Secret is valid and up to date: keep it as-is.
    Keep,
    /// Secret is valid but rotation is enabled and rotation annotations are
    /// missing: patch them onto the Secret without regenerating the key.
    AddRotationAnnotations,
    /// Rotation is due: rotate the key in place.
    Rotate,
    /// Secret is malformed or has drifted from the desired configuration;
    /// delete it and recreate it (the audit reason, then why in words).
    Recreate(AuditReason, String),
}

/// Decide what to do with an existing RNDC `Secret`.
///
/// Pure decision logic extracted from `create_or_update_rndc_secret_with_config`
/// so the ordering is unit-testable. Malformedness is checked FIRST: a Secret
/// with missing data or missing required keys must be recreated, and none of
/// the rotation / drift checks may run against it (running them on a stale
/// in-memory copy after deletion previously caused an early return that left
/// the Secret deleted but never recreated).
///
/// # Arguments
///
/// * `secret` - The existing RNDC `Secret` fetched from the API server
/// * `config` - Desired RNDC configuration (resolved via precedence)
///
/// # Returns
///
/// The [`RndcSecretAction`] to perform for this Secret.
///
/// # Errors
///
/// Returns an error if rotation annotations exist but cannot be parsed.
pub(super) fn evaluate_existing_rndc_secret(
    secret: &Secret,
    config: &crate::crd::RndcKeyConfig,
) -> Result<RndcSecretAction> {
    // A mirror of a secretRef key is never kept or rotated as a generated
    // key (ADR-0023, Decision 4).
    if let Some(source) = secret
        .metadata
        .annotations
        .as_ref()
        .and_then(|a| a.get(crate::constants::ANNOTATION_RNDC_SOURCE_SECRET))
    {
        return Ok(RndcSecretAction::Recreate(
            AuditReason::ModeSwitch,
            format!(
                "it mirrors the secretRef Secret '{source}', and the instance now uses a generated key"
            ),
        ));
    }

    // Malformed Secrets must be recreated before any other check.
    let Some(data) = secret.data.as_ref() else {
        return Ok(RndcSecretAction::Recreate(
            AuditReason::RecreateMalformed,
            "Secret has no data".to_string(),
        ));
    };
    if RNDC_SECRET_REQUIRED_KEYS
        .iter()
        .any(|key| !data.contains_key(*key))
    {
        return Ok(RndcSecretAction::Recreate(
            AuditReason::RecreateMalformed,
            "Secret is missing required keys".to_string(),
        ));
    }

    // Rotation annotations need to be added before rotation can be evaluated.
    let has_annotations = secret
        .metadata
        .annotations
        .as_ref()
        .and_then(|a| a.get(crate::constants::ANNOTATION_RNDC_CREATED_AT))
        .is_some();
    if config.auto_rotate && !has_annotations {
        return Ok(RndcSecretAction::AddRotationAnnotations);
    }

    if config.auto_rotate && should_rotate_secret(secret, config)? {
        return Ok(RndcSecretAction::Rotate);
    }

    // Configuration drift: the key algorithm changed in the spec.
    let current_algorithm = data.get("algorithm").map_or_else(
        || "unknown".to_string(),
        |v| String::from_utf8_lossy(&v.0).into_owned(),
    );
    let desired_algorithm = config.algorithm.as_str();
    if current_algorithm != desired_algorithm {
        return Ok(RndcSecretAction::Recreate(
            AuditReason::RecreateAlgorithm,
            format!(
                "algorithm mismatch (current: {current_algorithm}, desired: {desired_algorithm})"
            ),
        ));
    }

    Ok(RndcSecretAction::Keep)
}

/// The on-demand rotation request on `instance`, if any.
///
/// Reads [`crate::constants::ANNOTATION_RNDC_ROTATE_REQUEST`]; a blank value
/// is no request.
///
/// # Arguments
///
/// * `instance` - The `Bind9Instance` whose generated RNDC key is reconciled
///
/// # Returns
///
/// The trimmed request value, or `None`.
#[must_use]
pub(super) fn requested_rndc_rotation(instance: &Bind9Instance) -> Option<&str> {
    instance
        .metadata
        .annotations
        .as_ref()?
        .get(crate::constants::ANNOTATION_RNDC_ROTATE_REQUEST)
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
}

/// Whether `secret` still has to be replaced to serve `requested`.
///
/// The Secret records the request it was generated for in
/// [`crate::constants::ANNOTATION_RNDC_ROTATION_REQUEST_SERVED`]; a request
/// that differs from it is pending. `autoRotate` plays no part: this is the
/// path for a suspected compromise.
///
/// # Arguments
///
/// * `secret` - The existing generated RNDC key Secret
/// * `requested` - The value of [`requested_rndc_rotation`]
///
/// # Returns
///
/// `true` when the key must be replaced now.
#[must_use]
pub(super) fn rndc_rotation_request_pending(secret: &Secret, requested: Option<&str>) -> bool {
    let Some(requested) = requested else {
        return false;
    };
    let served = secret
        .metadata
        .annotations
        .as_ref()
        .and_then(|a| a.get(crate::constants::ANNOTATION_RNDC_ROTATION_REQUEST_SERVED));
    served.map(String::as_str) != Some(requested)
}

/// What to do with an instance's `{instance}-rndc-key` mirror of a
/// `rndcKey.secretRef` key (ADR-0023), decided by [`mirror_step`].
#[derive(Debug, PartialEq, Eq)]
pub(super) enum MirrorStep {
    /// The mirror holds the source's key and names its source.
    Keep,
    /// Write the mirror; `rolls_pods` when it held a different key, since
    /// the pods mount the same Secret name and their template would not
    /// otherwise change.
    Write { rolls_pods: bool },
}

/// Decides whether the mirror must be (re)written.
///
/// # Arguments
///
/// * `existing` - The current `{instance}-rndc-key`, if any (a mirror or a
///   generated key)
/// * `desired` - The key built from the source Secret
/// * `source` - The source Secret's name
/// * `source_version` - The source's `resourceVersion`
///
/// # Returns
///
/// [`MirrorStep::Keep`] when the data and the source annotations (name and
/// version) already match; otherwise [`MirrorStep::Write`], rolling the pods
/// when the Secret held another key (or one that cannot be parsed).
pub(super) fn mirror_step(
    existing: Option<&Secret>,
    desired: &crate::bind9::RndcKeyData,
    source: &str,
    source_version: Option<&str>,
) -> MirrorStep {
    let Some(current) = existing else {
        return MirrorStep::Write { rolls_pods: false };
    };
    let wanted =
        crate::bind9::rndc::create_rndc_mirror_secret("", "", desired, source, source_version);
    if current.data == wanted.data && current.metadata.annotations == wanted.metadata.annotations {
        return MirrorStep::Keep;
    }
    let current_key = current.data.as_ref().and_then(|data| {
        let bytes = data.iter().map(|(k, v)| (k.clone(), v.0.clone())).collect();
        Bind9Manager::parse_rndc_secret_data(&bytes).ok()
    });
    let same_key = current_key.is_some_and(|k| {
        k.name == desired.name && k.algorithm == desired.algorithm && k.secret == desired.secret
    });
    MirrorStep::Write {
        rolls_pods: !same_key,
    }
}

/// Whether a `rndcKey.secretRef` mirror is behind its source (ADR-0023), from
/// metadata alone (ADR-0024 Decision 3): the mirror records the source's
/// name and `resourceVersion`, so no key material is read to decide.
///
/// # Arguments
///
/// * `config` - The instance's resolved RNDC configuration
/// * `source` - The referenced Secret's metadata, if it exists
/// * `mirror` - The current `{instance}-rndc-key`'s metadata, if it exists
///
/// # Returns
///
/// `false` for a generated key. For a `secretRef`, `true` when the source or
/// the mirror is missing (so the full reconcile runs and reports it), or when
/// the mirror does not record the source's name and current version.
pub(super) fn secret_ref_mirror_stale(
    config: &crate::crd::RndcKeyConfig,
    source: Option<&ObjectMeta>,
    mirror: Option<&ObjectMeta>,
) -> bool {
    let Some(secret_ref) = config.secret_ref.as_ref() else {
        return false;
    };
    let (Some(source), Some(mirror)) = (source, mirror) else {
        return true;
    };
    let recorded = |key: &str| {
        mirror
            .annotations
            .as_ref()
            .and_then(|a| a.get(key))
            .map(String::as_str)
    };
    recorded(crate::constants::ANNOTATION_RNDC_SOURCE_SECRET) != Some(secret_ref.name.as_str())
        || recorded(crate::constants::ANNOTATION_RNDC_SOURCE_VERSION).is_none()
        || recorded(crate::constants::ANNOTATION_RNDC_SOURCE_VERSION)
            != source.resource_version.as_deref()
}

/// Validates the resolved `rndcKey.secretRef`, if any (ADR-0023).
///
/// # Arguments
///
/// * `instance_name` - The instance's name
/// * `config` - Its resolved RNDC configuration
///
/// # Errors
///
/// Returns an error when the referenced Secret's name lacks the `bindy-`
/// prefix (Decision 6), or names `{instance}-rndc-key`, the mirror the
/// operator would overwrite (Decision 5).
pub(super) fn validate_rndc_secret_ref(
    instance_name: &str,
    config: &crate::crd::RndcKeyConfig,
) -> Result<()> {
    let Some(secret_ref) = config.secret_ref.as_ref() else {
        return Ok(());
    };
    crate::safe_volume::validate_rndc_key_secret_name(&secret_ref.name)?;
    let mirror = default_rndc_secret_name(instance_name);
    if secret_ref.name == mirror {
        anyhow::bail!(
            "rndcKey.secretRef names '{mirror}', the Secret bindy writes this instance's key to; reference a different Secret"
        );
    }
    Ok(())
}

/// Mirrors a `rndcKey.secretRef` key into `{instance}-rndc-key`, the Secret
/// the pods mount (ADR-0023).
///
/// # Returns
///
/// The mirror's name.
///
/// # Errors
///
/// Returns an error, leaving any existing mirror in place, when the source
/// Secret cannot be read or holds no usable key, a GET of the mirror fails
/// with anything but 404, the instance has no UID, or a write or the
/// rollout patch fails.
async fn mirror_secret_ref_key(
    client: &Client,
    namespace: &str,
    instance: &Bind9Instance,
    secret_ref: &crate::crd::RndcSecretRef,
) -> Result<String> {
    let instance_name = instance.name_any();
    let mirror_name = default_rndc_secret_name(&instance_name);
    let secret_api = SecretApi::namespaced(client.clone(), namespace, Actor::Bind9Instance);
    let owner = format!("Bind9Instance {namespace}/{instance_name}");
    let source_missing = || {
        format!(
            "Failed to read RNDC Secret {namespace}/{} named by rndcKey.secretRef; {namespace}/{mirror_name} is kept",
            secret_ref.name
        )
    };

    // Metadata first: an unchanged source needs no key read (ADR-0024).
    let source_meta = secret_api
        .get_metadata_opt(&secret_ref.name)
        .await
        .with_context(source_missing)?
        .ok_or_else(|| anyhow::anyhow!("RNDC Secret {namespace}/{} not found", secret_ref.name))
        .with_context(source_missing)?;
    let mirror_meta = secret_api
        .get_metadata_opt(&mirror_name)
        .await
        .with_context(|| format!("Failed to read RNDC Secret {namespace}/{mirror_name}"))?;
    let config_ref = crate::crd::RndcKeyConfig {
        secret_ref: Some(secret_ref.clone()),
        ..super::config::default_rndc_config()
    };
    if !secret_ref_mirror_stale(
        &config_ref,
        Some(&source_meta.metadata),
        mirror_meta.as_ref().map(|m| &m.metadata),
    ) {
        return Ok(mirror_name);
    }

    let source = secret_api
        .get(
            &secret_ref.name,
            &SecretUse::new(SecretPurpose::RndcKeySource, AuditReason::MirrorSync)
                .owned_by(owner.clone()),
        )
        .await
        .with_context(source_missing)?;
    let source_version = source.metadata.resource_version.clone();
    let data = source
        .data
        .unwrap_or_default()
        .into_iter()
        .map(|(k, v)| (k, v.0))
        .collect();
    let key =
        crate::bind9::rndc::rndc_key_from_source_secret(&data, secret_ref).with_context(|| {
            format!(
                "RNDC Secret {namespace}/{} holds no usable key",
                secret_ref.name
            )
        })?;

    let mirror_use =
        |reason| SecretUse::new(SecretPurpose::RndcKeyMirror, reason).owned_by(owner.clone());
    let existing = secret_api
        .get_opt(&mirror_name, &mirror_use(AuditReason::MirrorSync))
        .await
        .with_context(|| format!("Failed to read RNDC Secret {namespace}/{mirror_name}"))?;
    let MirrorStep::Write { rolls_pods } = mirror_step(
        existing.as_ref(),
        &key,
        &secret_ref.name,
        source_version.as_deref(),
    ) else {
        return Ok(mirror_name);
    };

    let mut mirror = crate::bind9::rndc::create_rndc_mirror_secret(
        namespace,
        &mirror_name,
        &key,
        &secret_ref.name,
        source_version.as_deref(),
    );
    mirror.metadata.owner_references = Some(vec![controller_owner_reference(instance)?]);
    match existing {
        Some(current) => {
            // A generated key being replaced is a mode switch; a mirror is
            // following its source.
            let reason = if current
                .annotations()
                .contains_key(crate::constants::ANNOTATION_RNDC_SOURCE_SECRET)
            {
                AuditReason::MirrorSync
            } else {
                AuditReason::ModeSwitch
            };
            mirror.metadata.resource_version = current.metadata.resource_version;
            secret_api
                .replace(&mirror_name, &mirror, &mirror_use(reason))
                .await
        }
        None => {
            secret_api
                .create(&mirror, &mirror_use(AuditReason::Initial))
                .await
        }
    }
    .with_context(|| format!("Failed to write RNDC Secret {namespace}/{mirror_name}"))?;
    info!(
        "Mirrored RNDC Secret {}/{} into {}/{}",
        namespace, secret_ref.name, namespace, mirror_name
    );

    bindy_bind9::instances::invalidate_cached_rndc_key(namespace, &instance_name);
    if rolls_pods {
        trigger_deployment_rollout(client, namespace, &instance_name).await?;
    }
    Ok(mirror_name)
}

/// Create or update the RNDC Secret for BIND9 remote control
/// Creates or updates RNDC `Secret` based on configuration.
///
/// Supports three modes:
/// 1. **Auto-generated**: Operator creates and optionally rotates RNDC keys
/// 2. **Secret reference**: mirror the referenced `Secret`'s key into
///    `{instance}-rndc-key` (ADR-0023, never rotated)
/// 3. **Inline spec**: Create `Secret` from inline specification
///
/// # Arguments
///
/// * `client` - Kubernetes client
/// * `namespace` - Namespace for the `Secret`
/// * `instance` - `Bind9Instance` resource (its name names the generated
///   `Secret`, [`rndc_secret_name`])
/// * `config` - RNDC configuration (resolved via precedence)
///
/// # Returns
///
/// Returns the `Secret` name to use in `Deployment` configuration.
///
/// # Errors
///
/// Returns error if `Secret` creation/update fails, the instance has no UID
/// for the owner reference, or an API call fails.
#[allow(clippy::too_many_lines)] // Function implements three Secret modes
async fn create_or_update_rndc_secret_with_config(
    client: &Client,
    namespace: &str,
    instance: &Bind9Instance,
    config: &crate::crd::RndcKeyConfig,
) -> Result<String> {
    // Mode 1: mirror the key of the Secret secret_ref names
    if let Some(ref secret_ref) = config.secret_ref {
        return mirror_secret_ref_key(client, namespace, instance, secret_ref).await;
    }

    // Mode 2 & 3: Create/manage Secret (inline spec name or the generated
    // default), named by the helper the drift check and loader share.
    let secret_name = rndc_secret_name(instance, config);

    let secret_api = SecretApi::namespaced(client.clone(), namespace, Actor::Bind9Instance);
    let owner = format!("Bind9Instance {namespace}/{}", instance.name_any());
    let key_use = |reason| SecretUse::new(SecretPurpose::RndcKey, reason).owned_by(owner.clone());

    // Check the existing Secret (if any) and decide what to do with it. The
    // decision logic is a pure function so that the malformed/rotation/drift
    // ordering is unit-testable; only `Recreate` falls through to the
    // creation path below; every other action returns early.
    // A failed GET is not "absent": treating it so deleted and regenerated a
    // working key (ADR-0023, Decision 5).
    let current = secret_api
        .get_opt(&secret_name, &key_use(AuditReason::Verify))
        .await
        .with_context(|| format!("Failed to read RNDC Secret {namespace}/{secret_name}"))?;
    let mut create_reason = AuditReason::Initial;
    let requested_rotation = requested_rndc_rotation(instance);
    match current {
        Some(existing_secret)
            if rndc_rotation_request_pending(&existing_secret, requested_rotation) =>
        {
            warn!(
                "RNDC Secret {}/{} rotation requested by annotation {} = {:?}, replacing the key",
                namespace,
                secret_name,
                crate::constants::ANNOTATION_RNDC_ROTATE_REQUEST,
                requested_rotation
            );
            secret_api
                .delete(&secret_name, &key_use(AuditReason::Rotation))
                .await?;
            create_reason = AuditReason::Rotation;
            // Fall through to create a new Secret below
        }
        Some(existing_secret) => match evaluate_existing_rndc_secret(&existing_secret, config)? {
            RndcSecretAction::Keep => {
                info!(
                    "RNDC Secret {}/{} exists and is valid, skipping creation",
                    namespace, secret_name
                );
                return Ok(secret_name);
            }
            RndcSecretAction::AddRotationAnnotations => {
                info!(
                    "RNDC Secret {}/{} missing rotation annotations, adding them",
                    namespace, secret_name
                );
                add_rotation_annotations_to_secret(
                    &secret_api,
                    &secret_name,
                    config,
                    &key_use(AuditReason::Rotation),
                )
                .await?;
                return Ok(secret_name);
            }
            RndcSecretAction::Rotate => {
                info!(
                    "RNDC Secret {}/{} rotation is due, rotating",
                    namespace, secret_name
                );
                rotate_rndc_secret(
                    client,
                    &secret_api,
                    namespace,
                    &secret_name,
                    config,
                    instance,
                    &existing_secret,
                    &key_use(AuditReason::Rotation),
                )
                .await?;
                return Ok(secret_name);
            }
            RndcSecretAction::Recreate(reason, detail) => {
                warn!(
                    "RNDC Secret {}/{} will be recreated: {}",
                    namespace, secret_name, detail
                );
                secret_api.delete(&secret_name, &key_use(reason)).await?;
                create_reason = reason;
                // Fall through to create a new Secret below
            }
        },
        None => {
            info!(
                "RNDC Secret {}/{} does not exist, creating",
                namespace, secret_name
            );
        }
    }

    // Mode 2: Create from inline spec
    if let Some(_secret_spec) = &config.secret {
        // TODO: Implement inline Secret creation from SecretSpec
        // For now, fall through to auto-generated
        info!("Creating RNDC Secret from inline spec with rotation enabled");
    }

    // Mode 3: Auto-generate Secret
    let mut key_data = Bind9Manager::generate_rndc_key();
    key_data.name = crate::constants::RNDC_OPERATOR_KEY_NAME.to_string();
    key_data.algorithm = config.algorithm.clone();

    // Calculate rotation timestamps if enabled
    let created_at = Timestamp::now();
    let rotate_after = if config.auto_rotate {
        crate::bind9::duration::parse_duration(&config.rotate_after).ok()
    } else {
        None
    };

    // Create Secret with annotations using helper function
    let secret = crate::bind9::rndc::create_rndc_secret_with_annotations(
        namespace,
        &secret_name,
        &key_data,
        created_at,
        rotate_after,
        0, // Initial rotation count
    )?;

    // Add owner reference (fails fast when the instance has no UID)
    let owner_ref = controller_owner_reference(instance)?;

    let mut secret_with_owner = secret;
    secret_with_owner
        .metadata
        .owner_references
        .get_or_insert_with(Vec::new)
        .push(owner_ref);
    // Record the request this key serves, so it rotates once per request.
    if let Some(request) = requested_rotation {
        secret_with_owner
            .metadata
            .annotations
            .get_or_insert_with(Default::default)
            .insert(
                crate::constants::ANNOTATION_RNDC_ROTATION_REQUEST_SERVED.to_string(),
                request.to_string(),
            );
    }

    // Create the Secret
    if config.auto_rotate {
        info!(
            "Creating RNDC Secret {}/{} with rotation enabled (rotate after: {})",
            namespace, secret_name, config.rotate_after
        );
    } else {
        info!(
            "Creating RNDC Secret {}/{} without rotation",
            namespace, secret_name
        );
    }

    secret_api
        .create(&secret_with_owner, &key_use(create_reason))
        .await?;

    // The pods mount the same name, so a new key reaches them only through a
    // rollout (ADR-0023, Decision 4). That holds for a Secret that was absent
    // too: one deleted out of band and regenerated here leaves running pods on
    // the old key. With no Deployment yet the rollout is a no-op; it is
    // created after the Secret, with the new key.
    bindy_bind9::instances::invalidate_cached_rndc_key(namespace, &instance.name_any());
    trigger_deployment_rollout(client, namespace, &instance.name_any()).await?;

    Ok(secret_name)
}

/// Adds rotation annotations to an existing RNDC `Secret` without regenerating the key.
///
/// This is used when rotation is enabled for a Secret that was created without rotation.
///
/// # Arguments
///
/// * `secret_api` - The audited Secret API (ADR-0024)
/// * `secret_name` - Name of the Secret to update
/// * `config` - RNDC configuration with rotation settings
/// * `secret_use` - The operation's audit purpose, reason and owner
///
/// # Errors
///
/// Returns error if Secret patch fails or duration parsing fails.
async fn add_rotation_annotations_to_secret(
    secret_api: &SecretApi,
    secret_name: &str,
    config: &crate::crd::RndcKeyConfig,
    secret_use: &SecretUse,
) -> Result<()> {
    use kube::api::{Patch, PatchParams};
    use std::collections::BTreeMap;

    let created_at = Timestamp::now();
    let rotate_after = crate::bind9::duration::parse_duration(&config.rotate_after)?;
    let rotate_at = created_at
        .checked_add(SignedDuration::try_from(rotate_after)?)
        .context("RNDC rotate-at is past the largest representable timestamp")?;

    let mut annotations = BTreeMap::new();
    annotations.insert(
        crate::constants::ANNOTATION_RNDC_CREATED_AT.to_string(),
        created_at.to_string(),
    );
    annotations.insert(
        crate::constants::ANNOTATION_RNDC_ROTATE_AT.to_string(),
        rotate_at.to_string(),
    );
    annotations.insert(
        crate::constants::ANNOTATION_RNDC_ROTATION_COUNT.to_string(),
        "0".to_string(),
    );

    let patch = serde_json::json!({
        "metadata": {
            "annotations": annotations
        }
    });

    info!(
        "Adding rotation annotations to existing Secret {} (rotate at: {})",
        secret_name,
        rotate_at.to_string()
    );

    secret_api
        .patch(
            secret_name,
            &PatchParams::apply("bindy-operator"),
            &Patch::Merge(&patch),
            secret_use,
        )
        .await?;

    Ok(())
}

/// Checks if RNDC `Secret` rotation is due.
///
/// # Arguments
///
/// * `secret` - The RNDC `Secret` to check
/// * `config` - RNDC configuration with rotation settings
///
/// # Returns
///
/// Returns `true` if rotation is due, `false` otherwise.
///
/// # Rotation Criteria
///
/// - Auto-rotation must be enabled in config
/// - `rotate_at` annotation must be in the past
/// - At least 1 hour must have passed since last rotation (rate limit)
///
/// # Errors
///
/// Returns error if annotation parsing fails.
pub(super) fn should_rotate_secret(
    secret: &Secret,
    config: &crate::crd::RndcKeyConfig,
) -> Result<bool> {
    // Auto-rotation must be enabled
    if !config.auto_rotate {
        return Ok(false);
    }

    // Parse rotation annotations
    let Some(annotations) = &secret.metadata.annotations else {
        debug!("Secret has no annotations, rotation not due");
        return Ok(false);
    };

    let (created_at, rotate_at, _rotation_count) =
        crate::bind9::rndc::parse_rotation_annotations(annotations)?;

    let now = Timestamp::now();

    // Rate limit: Ensure at least 1 hour has passed since creation/last rotation
    let time_since_creation = now.duration_since(created_at);
    if time_since_creation.as_hours() < crate::constants::MIN_TIME_BETWEEN_ROTATIONS_HOURS {
        debug!(
            "Skipping rotation - Secret was created/rotated {} minutes ago (min 1 hour required)",
            time_since_creation.as_mins()
        );
        return Ok(false);
    }

    // Check if rotation is due based on rotate_at annotation
    Ok(crate::bind9::rndc::is_rotation_due(rotate_at, now))
}

/// Rotates RNDC `Secret` by generating new key and updating annotations.
///
/// # Arguments
///
/// * `client` - Kubernetes client
/// * `namespace` - `Secret` namespace
/// * `secret_name` - Name of the `Secret` to rotate
/// * `config` - RNDC configuration with rotation settings
/// * `instance` - `Bind9Instance` for owner reference
/// * `existing_secret` - Current `Secret` (for incrementing rotation count)
///
/// # Rotation Process
///
/// 1. Generate new RNDC key
/// 2. Increment rotation count from existing `Secret`
/// 3. Update `Secret` with new key data
/// 4. Update annotations: `created_at`, `rotate_at`, `rotation_count`
/// 5. Trigger `Deployment` rollout via annotation
///
/// # Errors
///
/// Returns error if `Secret` update fails or annotation parsing fails.
#[allow(clippy::too_many_arguments)] // the audit context rides along
async fn rotate_rndc_secret(
    client: &Client,
    secret_api: &SecretApi,
    namespace: &str,
    secret_name: &str,
    config: &crate::crd::RndcKeyConfig,
    instance: &Bind9Instance,
    existing_secret: &Secret,
    secret_use: &SecretUse,
) -> Result<()> {
    // Parse existing rotation annotations
    let annotations = existing_secret
        .metadata
        .annotations
        .as_ref()
        .context("Secret missing annotations")?;

    let (_created_at, _rotate_at, rotation_count) =
        crate::bind9::rndc::parse_rotation_annotations(annotations)?;

    // Increment rotation count
    let new_rotation_count = rotation_count + 1;

    info!(
        "Rotating RNDC Secret {}/{} (rotation #{})",
        namespace, secret_name, new_rotation_count
    );

    // Generate new RNDC key
    let mut key_data = Bind9Manager::generate_rndc_key();
    key_data.name = crate::constants::RNDC_OPERATOR_KEY_NAME.to_string();
    key_data.algorithm = config.algorithm.clone();

    // Calculate new rotation timestamps
    let created_at = Timestamp::now();
    let rotate_after = crate::bind9::duration::parse_duration(&config.rotate_after)?;

    // Create new Secret with updated annotations and data
    let new_secret = crate::bind9::rndc::create_rndc_secret_with_annotations(
        namespace,
        secret_name,
        &key_data,
        created_at,
        Some(rotate_after),
        new_rotation_count,
    )?;

    // Preserve owner references from existing Secret
    let mut updated_secret = new_secret;
    updated_secret
        .metadata
        .owner_references
        .clone_from(&existing_secret.metadata.owner_references);
    // Keep the on-demand request this key line already served, or the next
    // reconcile would take it for a new one and rotate again.
    if let Some(served) = annotations.get(crate::constants::ANNOTATION_RNDC_ROTATION_REQUEST_SERVED)
    {
        updated_secret
            .metadata
            .annotations
            .get_or_insert_with(Default::default)
            .insert(
                crate::constants::ANNOTATION_RNDC_ROTATION_REQUEST_SERVED.to_string(),
                served.clone(),
            );
    }

    // Replace the Secret
    secret_api
        .replace(secret_name, &updated_secret, secret_use)
        .await?;

    // Record and zone writes reuse a loaded key for a short while (ADR-0015):
    // drop it now so the next write reads the rotated one.
    bindy_bind9::instances::invalidate_cached_rndc_key(namespace, &instance.name_any());

    info!(
        "Successfully rotated RNDC Secret {}/{} (rotation #{})",
        namespace, secret_name, new_rotation_count
    );

    // Trigger Deployment rollout by patching pod template annotation
    trigger_deployment_rollout(client, namespace, &instance.name_any()).await?;

    Ok(())
}

/// Triggers a `Deployment` rollout by updating pod template annotation.
///
/// # Arguments
///
/// * `client` - Kubernetes client
/// * `namespace` - Deployment namespace
/// * `instance_name` - Name of the `Bind9Instance` (= Deployment name)
///
/// # Errors
///
/// Returns error if Deployment patch fails.
async fn trigger_deployment_rollout(
    client: &Client,
    namespace: &str,
    instance_name: &str,
) -> Result<()> {
    use serde_json::json;

    let deployment_api: Api<Deployment> = Api::namespaced(client.clone(), namespace);

    // Patch deployment pod template annotation to trigger rolling restart
    let patch = json!({
        "spec": {
            "template": {
                "metadata": {
                    "annotations": {
                        crate::constants::ANNOTATION_RNDC_ROTATED_AT: bindy_controller_sdk::time::now_rfc3339()
                    }
                }
            }
        }
    });

    // No Deployment yet: it is created after the Secret, with the new key.
    match deployment_api
        .patch(
            instance_name,
            &PatchParams::default(),
            &kube::api::Patch::Merge(&patch),
        )
        .await
    {
        Ok(_) => {}
        Err(e) if bindy_controller_sdk::kube_errors::is_not_found(&e) => return Ok(()),
        Err(e) => return Err(e.into()),
    }

    info!(
        "Triggered Deployment {}/{} rollout after RNDC rotation",
        namespace, instance_name
    );

    Ok(())
}

/// Create or update the `ConfigMap` for BIND9 configuration
///
/// **Note:** If the instance belongs to a cluster (has `spec.clusterRef`), this function
/// does NOT create an instance-specific `ConfigMap`. Instead, the instance will use the
/// cluster-level shared `ConfigMap` created by the `Bind9Cluster` reconciler.
/// The ConfigMap `instance`'s pods mount, rendered as bindy wants it.
///
/// * A cluster-managed instance (`clusterRef` naming a `Bind9Cluster`)
///   mounts the cluster's shared `<cluster>-config`, rendered exactly as the
///   cluster reconciler renders it ([`build_cluster_configmap`]), so either
///   reconciler writing it writes the same bytes.
/// * A standalone instance mounts its own `<name>-config` ([`build_configmap`]).
/// * Custom `configMapRefs` on the cluster, or a `clusterRef` that names no
///   `Bind9Cluster` here (a `ClusterBind9Provider`), leave nothing for this
///   reconciler to keep current: `None`.
///
/// # Errors
///
/// Returns an error if an ACL, forwarder or listen entry fails validation.
pub(super) fn desired_configmap_for_instance(
    name: &str,
    namespace: &str,
    instance: &Bind9Instance,
    cluster: Option<&Bind9Cluster>,
) -> anyhow::Result<Option<ConfigMap>> {
    if !instance.spec.cluster_ref.is_empty() {
        let Some(cluster) = cluster else {
            return Ok(None);
        };
        let custom = cluster
            .spec
            .common
            .config_map_refs
            .as_ref()
            .is_some_and(|refs| refs.named_conf.is_some() || refs.named_conf_options.is_some());
        if custom {
            return Ok(None);
        }
        return build_cluster_configmap(&instance.spec.cluster_ref, namespace, cluster).map(Some);
    }

    // Standalone: role-specific allow-transfer from a namespace-scoped
    // cluster, if one was passed in.
    let role_allow_transfer =
        cluster.and_then(|c| c.spec.common.role_allow_transfer(instance.spec.role));
    build_configmap(name, namespace, instance, cluster, role_allow_transfer).map(Some)
}

/// The names of the children the drift check looks for, taken from the
/// helpers the writers use, so the check and the apply never disagree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DriftChildNames {
    /// The `ConfigMap` the pods mount ([`instance_configmap_name`])
    pub configmap: String,
    /// The RNDC `Secret` the pods mount ([`rndc_secret_name`])
    pub rndc_secret: String,
}

/// The `ConfigMap` and RNDC `Secret` an instance's Deployment mounts.
///
/// # Arguments
///
/// * `name` - The instance name
/// * `instance` - The `Bind9Instance`
/// * `rndc_config` - Its resolved RNDC configuration
///   ([`resolve_full_rndc_config`])
pub(super) fn drift_child_names(
    name: &str,
    instance: &Bind9Instance,
    rndc_config: &crate::crd::RndcKeyConfig,
) -> DriftChildNames {
    DriftChildNames {
        configmap: instance_configmap_name(name, instance),
        rndc_secret: rndc_secret_name(instance, rndc_config),
    }
}

/// Whether the BIND config `instance` runs on is behind what bindy renders:
/// the mounted ConfigMap's data differs from `desired`, or the Deployment's
/// pods carry another [`crate::bind9_resources::CONFIG_HASH_ANNOTATION`].
///
/// The instance reconciler skips its resource step when the spec, the parent
/// and every resource look unchanged; this is what makes an operator upgrade
/// that renders differently count as a change.
///
/// # Arguments
///
/// * `actual_configmap` - The ConfigMap the pods mount, if it exists
/// * `deployment` - The instance's Deployment, if it exists
/// * `desired` - [`desired_configmap_for_instance`]; `None` means nothing is
///   generated to keep current, which is never drift
#[must_use]
pub(super) fn config_drifted(
    actual_configmap: Option<&ConfigMap>,
    deployment: Option<&Deployment>,
    desired: Option<&ConfigMap>,
) -> bool {
    let Some(desired) = desired else {
        return false;
    };
    if actual_configmap.map(|cm| &cm.data) != Some(&desired.data) {
        return true;
    }
    let desired_hash = crate::bind9_resources::configmap_data_hash(desired);
    deployment.and_then(config_hash_of) != Some(desired_hash.as_str())
}

/// Write the ConfigMap `instance`'s pods mount when its content differs from
/// what bindy renders, and return the hash of that content.
///
/// Comparing content rather than the cluster's generation is what lets an
/// operator upgrade that renders the same spec differently reach a running
/// cluster: every instance is reconciled when the operator starts.
///
/// # Returns
///
/// The [`crate::bind9_resources::configmap_data_hash`] of the desired
/// ConfigMap, or `None` when there is none to keep current.
///
/// # Errors
///
/// Returns an error if rendering fails or the API rejects the write.
async fn create_or_update_configmap(
    client: &Client,
    namespace: &str,
    name: &str,
    instance: &Bind9Instance,
    cluster: Option<&Bind9Cluster>,
) -> Result<Option<String>> {
    let Some(configmap) = desired_configmap_for_instance(name, namespace, instance, cluster)?
    else {
        debug!(
            "Instance {}/{} has no generated ConfigMap to keep current",
            namespace, name
        );
        return Ok(None);
    };
    let hash = crate::bind9_resources::configmap_data_hash(&configmap);
    let cm_name = configmap.metadata.name.clone().unwrap_or_default();
    let cm_api: Api<ConfigMap> = Api::namespaced(client.clone(), namespace);

    match cm_api.get_opt(&cm_name).await? {
        Some(current) if current.data == configmap.data => {
            debug!("ConfigMap {}/{} is current", namespace, cm_name);
        }
        Some(_) => {
            info!(
                "Updating ConfigMap {}/{} (rendered config changed)",
                namespace, cm_name
            );
            cm_api
                .replace(&cm_name, &PostParams::default(), &configmap)
                .await?;
        }
        None => {
            info!("Creating ConfigMap {}/{}", namespace, cm_name);
            cm_api.create(&PostParams::default(), &configmap).await?;
        }
    }
    Ok(Some(hash))
}

/// The [`crate::bind9_resources::CONFIG_HASH_ANNOTATION`] on a Deployment's
/// pod template, if set.
fn config_hash_of(deployment: &Deployment) -> Option<&str> {
    deployment
        .spec
        .as_ref()?
        .template
        .metadata
        .as_ref()?
        .annotations
        .as_ref()?
        .get(crate::bind9_resources::CONFIG_HASH_ANNOTATION)
        .map(String::as_str)
}

/// The bind9 container of a Deployment, if present.
fn bind9_container(deployment: &Deployment) -> Option<&k8s_openapi::api::core::v1::Container> {
    deployment
        .spec
        .as_ref()?
        .template
        .spec
        .as_ref()?
        .containers
        .iter()
        .find(|c| c.name == crate::constants::CONTAINER_NAME_BIND9)
}

/// Whether `desired` has a pod volume, or a bind9 volume mount, that
/// `current` lacks. Compared by name and by (name, mountPath): the API server
/// adds defaults to the stored object, so whole-value equality would report
/// a change on every reconcile.
pub(super) fn volumes_missing(current: &Deployment, desired: &Deployment) -> bool {
    let volume_names = |d: &Deployment| -> std::collections::BTreeSet<String> {
        d.spec
            .as_ref()
            .and_then(|s| s.template.spec.as_ref())
            .and_then(|p| p.volumes.as_ref())
            .map(|v| v.iter().map(|vol| vol.name.clone()).collect())
            .unwrap_or_default()
    };
    let mounts = |d: &Deployment| -> std::collections::BTreeSet<(String, String)> {
        bind9_container(d)
            .and_then(|c| c.volume_mounts.as_ref())
            .map(|m| {
                m.iter()
                    .map(|vm| (vm.name.clone(), vm.mount_path.clone()))
                    .collect()
            })
            .unwrap_or_default()
    };
    !volume_names(desired).is_subset(&volume_names(current))
        || !mounts(desired).is_subset(&mounts(current))
}

/// The pod `volumes` and bind9 `volumeMounts` patch fragments for `desired`,
/// each a strategic-merge `$patch: replace` list, so a volume or mount bindy
/// no longer renders is removed rather than left behind.
///
/// # Returns
///
/// `(volumes, bind9 volume mounts)`, either `null` when `desired` has none.
fn build_volumes_patch(desired: &Deployment) -> (serde_json::Value, serde_json::Value) {
    let replace_list = |items: Vec<serde_json::Value>| {
        let mut list = vec![json!({"$patch": "replace"})];
        list.extend(items);
        json!(list)
    };
    let volumes = desired
        .spec
        .as_ref()
        .and_then(|s| s.template.spec.as_ref())
        .and_then(|p| p.volumes.as_ref())
        .map_or(json!(null), |v| {
            replace_list(v.iter().map(|vol| json!(vol)).collect())
        });
    let mounts = bind9_container(desired)
        .and_then(|c| c.volume_mounts.as_ref())
        .map_or(json!(null), |m| {
            replace_list(m.iter().map(|vm| json!(vm)).collect())
        });
    (volumes, mounts)
}

/// The names of a Deployment's init containers, in order.
fn init_container_names(d: &Deployment) -> Vec<String> {
    d.spec
        .as_ref()
        .and_then(|s| s.template.spec.as_ref())
        .and_then(|p| p.init_containers.as_ref())
        .map(|c| c.iter().map(|c| c.name.clone()).collect())
        .unwrap_or_default()
}

/// The pod `initContainers` patch fragment for `desired`: a strategic-merge
/// `$patch: replace` list, empty when `desired` has none, so an init
/// container bindy no longer renders (e.g. after leaving
/// `keysFrom.secretRef`, ADR-0012) is removed rather than left behind.
fn build_init_containers_patch(desired: &Deployment) -> serde_json::Value {
    let mut list = vec![json!({"$patch": "replace"})];
    if let Some(init) = desired
        .spec
        .as_ref()
        .and_then(|s| s.template.spec.as_ref())
        .and_then(|p| p.init_containers.as_ref())
    {
        list.extend(init.iter().map(|c| json!(c)));
    }
    json!(list)
}

/// What a Deployment update would change, which decides whether it is
/// staggered (ADR-0018).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DeploymentChange {
    /// Nothing to patch.
    None,
    /// Only `spec.replicas` differs: applied at once, rolls nothing.
    Scale,
    /// Something under `spec.template` differs: the patch rolls the pods,
    /// so it waits for conflicting rollouts.
    Template,
}

/// Classify the difference between the current and desired Deployment.
///
/// A pod-template difference wins over a replica difference: the patch that
/// applies it rolls the pods either way.
fn deployment_change(current: &Deployment, desired: &Deployment) -> DeploymentChange {
    if let Some(field) = template_difference(current, desired) {
        debug!("Pod template differs in {field}");
        return DeploymentChange::Template;
    }
    replica_change(current, desired)
}

/// [`DeploymentChange::Scale`] when `spec.replicas` differs, else
/// [`DeploymentChange::None`]. The pod template is not looked at.
fn replica_change(current: &Deployment, desired: &Deployment) -> DeploymentChange {
    let desired_replicas = desired.spec.as_ref().and_then(|s| s.replicas);
    let current_replicas = current.spec.as_ref().and_then(|s| s.replicas);
    if desired_replicas != current_replicas {
        debug!(
            "Replicas changed: current={:?}, desired={:?}",
            current_replicas, desired_replicas
        );
        return DeploymentChange::Scale;
    }
    DeploymentChange::None
}

/// Check if a deployment needs updating by comparing current and desired
/// state: [`deployment_change`] is anything but [`DeploymentChange::None`].
#[cfg(test)]
fn deployment_needs_update(current: &Deployment, desired: &Deployment) -> bool {
    deployment_change(current, desired) != DeploymentChange::None
}

/// The bindcar (`api`) container of a Deployment's pod template.
fn bindcar_container(deployment: &Deployment) -> Option<&k8s_openapi::api::core::v1::Container> {
    deployment
        .spec
        .as_ref()?
        .template
        .spec
        .as_ref()?
        .containers
        .iter()
        .find(|c| c.name == crate::constants::CONTAINER_NAME_BINDCAR)
}

/// The first pod-template field bindy owns in which the running Deployment
/// differs from the rendered one, or `None` when they match. The fields:
/// - the BIND config hash on the pod template
///   ([`crate::bind9_resources::CONFIG_HASH_ANNOTATION`])
/// - volumes and bind9 volume mounts, init containers
/// - the bindcar container's image, env, imagePullPolicy and resources
/// - topology spread constraints, the pod's `readinessGates` (ADR-0017) and
///   the pod template labels
///
/// Fields are compared semantically ([`super::template_drift`]): what the
/// API server stores for an absent or non-canonical value equals that value.
/// A plain `!=` reported a difference no patch could remove, and with the
/// rollout queue (ADR-0018) that became a reconcile hot loop.
///
/// # Returns
/// A short name of the differing field, for logs.
fn template_difference(current: &Deployment, desired: &Deployment) -> Option<&'static str> {
    // The BIND config the pods mount changed: roll them.
    if let Some(desired_hash) = config_hash_of(desired) {
        if config_hash_of(current) != Some(desired_hash) {
            return Some("the BIND config hash");
        }
    }

    // A volume or bind9 mount bindy now renders (e.g. the DNSSEC key volume
    // after signing was enabled) is missing from the running Deployment.
    if volumes_missing(current, desired) {
        return Some("pod volumes or bind9 volume mounts");
    }

    // An init container added or removed (the DNSSEC key copy, ADR-0012).
    if init_container_names(current) != init_container_names(desired) {
        return Some("init containers");
    }

    if let Some(field) = bindcar_difference(bindcar_container(current), bindcar_container(desired))
    {
        return Some(field);
    }

    // Scheduling fields. Without this the operator would happily create a
    // Deployment with topology spread constraints and then never reconcile a
    // later change to them: `placement` edits would silently never reach a
    // running Deployment.
    let current_pod = current.spec.as_ref().and_then(|s| s.template.spec.as_ref());
    let desired_pod = desired.spec.as_ref().and_then(|s| s.template.spec.as_ref());

    if !list_equivalent(
        current_pod.and_then(|p| p.topology_spread_constraints.as_ref()),
        desired_pod.and_then(|p| p.topology_spread_constraints.as_ref()),
    ) {
        return Some("topologySpreadConstraints");
    }

    // The zones-loaded readiness gate (ADR-0017). A Deployment created by an
    // operator that predates the gate has none; patching it in rolls the pods
    // once, after which every new pod waits for its zones.
    if !list_equivalent(
        current_pod.and_then(|p| p.readiness_gates.as_ref()),
        desired_pod.and_then(|p| p.readiness_gates.as_ref()),
    ) {
        return Some("readinessGates");
    }

    // Pod template labels. `bindy.firestoned.io/cluster` is added here rather
    // than in the (immutable) selector, so an operator upgrade has to be able
    // to patch it onto Deployments that predate it.
    if !map_equivalent(pod_template_labels(current), pod_template_labels(desired)) {
        return Some("pod template labels");
    }

    None
}

/// The labels on a Deployment's pod template.
fn pod_template_labels(
    deployment: &Deployment,
) -> Option<&std::collections::BTreeMap<String, String>> {
    deployment
        .spec
        .as_ref()?
        .template
        .metadata
        .as_ref()?
        .labels
        .as_ref()
}

/// The first bindcar container field bindy owns (image, env,
/// imagePullPolicy, resources) that differs, or the container's presence.
fn bindcar_difference(
    current: Option<&k8s_openapi::api::core::v1::Container>,
    desired: Option<&k8s_openapi::api::core::v1::Container>,
) -> Option<&'static str> {
    let (current, desired) = match (current, desired) {
        (Some(current), Some(desired)) => (current, desired),
        (None, None) => return None,
        _ => return Some("the bindcar container's presence"),
    };
    if current.image != desired.image {
        return Some("the bindcar image");
    }
    if !env_equivalent(current.env.as_ref(), desired.env.as_ref()) {
        return Some("the bindcar env");
    }
    if !pull_policy_equivalent(
        current.image_pull_policy.as_deref(),
        desired.image_pull_policy.as_deref(),
        desired.image.as_deref(),
    ) {
        return Some("the bindcar imagePullPolicy");
    }
    if !resources_equivalent(current.resources.as_ref(), desired.resources.as_ref()) {
        return Some("the bindcar resources");
    }
    None
}

/// Builds the `spec.template.spec` fragment that reconciles scheduling fields.
///
/// `topologySpreadConstraints` carries `patchMergeKey=topologyKey` +
/// `patchStrategy=merge`, so sending a plain list MERGES it by key and stale
/// constraints survive a removal. The `{"$patch": "replace"}` directive forces
/// the whole list to be replaced; `null` deletes the field outright.
fn build_placement_patch(desired: &Deployment) -> serde_json::Value {
    let desired_pod = desired.spec.as_ref().and_then(|s| s.template.spec.as_ref());

    let constraints = match desired_pod.and_then(|p| p.topology_spread_constraints.as_ref()) {
        Some(list) => {
            let mut items = vec![json!({"$patch": "replace"})];
            items.extend(list.iter().map(|c| json!(c)));
            json!(items)
        }
        None => json!(null),
    };

    json!({ "topologySpreadConstraints": constraints })
}

/// Builds the `spec.template.spec.readinessGates` value of a Deployment patch.
///
/// `readinessGates` has no patch merge key, so a strategic merge patch
/// replaces the list whole: the result is exactly the gates `desired`
/// renders (ADR-0017), or `null` to remove the field when it renders none.
fn build_readiness_gates_patch(desired: &Deployment) -> serde_json::Value {
    desired
        .spec
        .as_ref()
        .and_then(|s| s.template.spec.as_ref())
        .and_then(|p| p.readiness_gates.as_ref())
        .map_or(json!(null), |gates| json!(gates))
}

/// The strategic merge patch that brings a running Deployment to `deployment`
/// (the desired one): replicas, both containers' bindy-owned fields, init
/// containers, readiness gates, volumes, scheduling fields, labels and the
/// config hash. Pure: no I/O.
///
/// `spec.selector` is never patched: it is immutable.
fn build_deployment_patch(deployment: &Deployment) -> serde_json::Value {
    let api_container = deployment
        .spec
        .as_ref()
        .and_then(|s| s.template.spec.as_ref())
        .and_then(|pod_spec| {
            pod_spec
                .containers
                .iter()
                .find(|c| c.name == crate::constants::CONTAINER_NAME_BINDCAR)
        });

    let mut patch_containers = vec![];

    // bind9: name for ordering (strategic merge needs it) and its volume
    // mounts, so a key volume added after creation reaches the container.
    let (volumes_patch, bind9_mounts_patch) = build_volumes_patch(deployment);
    let mut bind9_patch = json!({ "name": crate::constants::CONTAINER_NAME_BIND9 });
    if !bind9_mounts_patch.is_null() {
        bind9_patch["volumeMounts"] = bind9_mounts_patch;
    }
    patch_containers.push(bind9_patch);

    // Add api container with only the fields we want to update
    if let Some(api) = api_container {
        let mut api_patch = json!({
            "name": crate::constants::CONTAINER_NAME_BINDCAR
        });

        // Only include image if it exists (from bindcarConfig)
        if let Some(ref image) = api.image {
            api_patch["image"] = json!(image);
        }

        // The env list is bindy's alone: replaced whole, so a variable removed
        // from bindcarConfig leaves the pods. A strategic merge of `env`
        // merges by name and kept removed entries forever, which the drift
        // check then reported as a difference on every operator start.
        if let Some(ref env) = api.env {
            let mut items = vec![json!({"$patch": "replace"})];
            items.extend(env.iter().map(|var| json!(var)));
            api_patch["env"] = serde_json::Value::Array(items);
        }

        // Ports, mounts and the readiness probe are bindy's alone too, and
        // each follows bindcarConfig: the port moves the listener, and TLS
        // adds the key pair mount and switches the probe to HTTPS. Leaving
        // them out meant enabling TLS on a running cluster delivered the env
        // vars and the pod volume but not the mount, so bindcar exited on a
        // missing certificate file. Lists are replaced whole so an entry bindy
        // no longer renders (the TLS mount after TLS is turned off) leaves the
        // pod; the probe is replaced whole so a changed handler does not merge
        // with the old one.
        let replace_list = |items: Vec<serde_json::Value>| {
            let mut list = vec![json!({"$patch": "replace"})];
            list.extend(items);
            serde_json::Value::Array(list)
        };
        if let Some(ref ports) = api.ports {
            api_patch["ports"] = replace_list(ports.iter().map(|p| json!(p)).collect());
        }
        if let Some(ref mounts) = api.volume_mounts {
            api_patch["volumeMounts"] = replace_list(mounts.iter().map(|m| json!(m)).collect());
        }
        if let Some(ref probe) = api.readiness_probe {
            let mut probe_patch = json!(probe);
            probe_patch["$patch"] = json!("replace");
            api_patch["readinessProbe"] = probe_patch;
        }

        // Only include imagePullPolicy if it exists (from bindcarConfig)
        if let Some(ref pull_policy) = api.image_pull_policy {
            api_patch["imagePullPolicy"] = json!(pull_policy);
        }

        // Only include resources if they exist (from bindcarConfig)
        if let Some(ref resources) = api.resources {
            api_patch["resources"] = json!(resources);
        }

        patch_containers.push(api_patch);
    }

    // Get labels from desired deployment (includes role label if present on instance)
    let labels = deployment.metadata.labels.as_ref();
    let pod_labels = deployment
        .spec
        .as_ref()
        .and_then(|s| s.template.metadata.as_ref())
        .and_then(|m| m.labels.as_ref());

    // NOTE: We do NOT patch spec.selector because it is immutable in Kubernetes
    // Attempting to change selector labels will cause an API error: "field is immutable"

    let mut patch = json!({
        "spec": {
            "replicas": deployment.spec.as_ref().and_then(|s| s.replicas),
            "template": {
                "spec": {
                    "containers": patch_containers,
                    "$setElementOrder/containers": [
                        {"name": crate::constants::CONTAINER_NAME_BIND9},
                        {"name": crate::constants::CONTAINER_NAME_BINDCAR}
                    ]
                }
            }
        }
    });

    // Init containers, replaced whole: bindy renders every one the pod has.
    patch["spec"]["template"]["spec"]["initContainers"] = build_init_containers_patch(deployment);

    // The zones-loaded readiness gate (ADR-0017), replaced whole.
    patch["spec"]["template"]["spec"]["readinessGates"] = build_readiness_gates_patch(deployment);

    // The pod's volumes, in the same Pod spec fragment as the scheduling fields.
    if !volumes_patch.is_null() {
        patch["spec"]["template"]["spec"]["volumes"] = volumes_patch;
    }

    // Merge the scheduling fields into the same Pod spec fragment.
    if let Some(pod_spec) = patch["spec"]["template"]["spec"].as_object_mut() {
        if let Some(placement) = build_placement_patch(deployment).as_object() {
            for (key, value) in placement {
                pod_spec.insert(key.clone(), value.clone());
            }
        }
    }

    // Add metadata labels if present
    // NOTE: Strategic merge will update/add our labels but preserve any other labels
    // added by other controllers (e.g., kubectl, Helm, etc.)
    if let Some(labels) = labels {
        patch["metadata"] = json!({"labels": labels});
    }

    // Add pod template labels if present
    // When pod template labels change, Kubernetes will recreate pods with new labels
    if let Some(pod_labels) = pod_labels {
        patch["spec"]["template"]["metadata"] = json!({"labels": pod_labels});
    }

    // The config hash rolls the pods when the BIND config they mount changed.
    if let Some(hash) = config_hash_of(deployment) {
        patch["spec"]["template"]["metadata"]["annotations"] =
            json!({ crate::bind9_resources::CONFIG_HASH_ANNOTATION: hash });
    }

    patch
}

/// The patch that applies only `spec.replicas` from `deployment`: what goes
/// through while a pod-template change is queued (ADR-0018). Pure: no I/O.
fn build_scale_patch(deployment: &Deployment) -> serde_json::Value {
    json!({
        "spec": {
            "replicas": deployment.spec.as_ref().and_then(|s| s.replicas),
        }
    })
}

/// Create or update the Deployment for BIND9
///
/// `rndc_secret_name` is the resolved RNDC `Secret` name returned by
/// `create_or_update_rndc_secret_with_config` (a `secretRef` / inline secret
/// name, or the auto-generated `{name}-rndc-key` default) and is threaded
/// into the Deployment's rndc-key volume and bindcar env secretKeyRefs.
///
/// Creation and replica changes are applied at once. A change under
/// `spec.template` rolls the pods, so it is applied only when the
/// [`RolloutGate`] allows it (ADR-0018); otherwise only a replica change, if
/// any, is patched and the instance reports the rollout it waits for.
///
/// # Returns
/// The [`RolloutStatus`] to report in the instance's status.
///
/// # Errors
/// Returns an error if the Deployment cannot be read, created or patched.
#[allow(clippy::too_many_arguments)]
async fn create_or_update_deployment(
    client: &Client,
    namespace: &str,
    name: &str,
    instance: &Bind9Instance,
    cluster: Option<&Bind9Cluster>,
    cluster_provider: Option<&crate::crd::ClusterBind9Provider>,
    rndc_secret_name: &str,
    config_hash: Option<&str>,
    gate: &RolloutGate<'_>,
) -> Result<RolloutStatus> {
    let mut deployment = build_deployment(
        name,
        namespace,
        instance,
        cluster,
        cluster_provider,
        rndc_secret_name,
    )?;
    if let Some(hash) = config_hash {
        crate::bind9_resources::stamp_config_hash(&mut deployment, hash);
    }
    let api: Api<Deployment> = Api::namespaced(client.clone(), namespace);
    let me = InstanceId::new(namespace, name);

    // Creation is never staggered: a new Deployment takes no pod out of
    // service.
    let Some(current_deployment) = api.get_opt(name).await? else {
        info!("Creating Deployment {}/{}", namespace, name);
        api.create(&PostParams::default(), &deployment).await?;
        gate.queue.forget(&me);
        return Ok(RolloutStatus::None);
    };

    let current_generation = current_deployment.metadata.generation.unwrap_or_default();
    let full_patch = build_deployment_patch(&deployment);
    let fingerprint = patch_fingerprint(&full_patch);

    // A pod-template change waits for conflicting rollouts (ADR-0018),
    // unless this very patch already changed nothing at this generation.
    let mut change = deployment_change(&current_deployment, &deployment);
    let mut decision = None;
    if change == DeploymentChange::Template {
        match gate.begin(instance, current_generation, fingerprint) {
            TemplateStart::KnownNoop => {
                debug!(
                    "Deployment {}/{}: the pod template patch is known to change nothing at generation {}, treating the template as up to date",
                    namespace, name, current_generation
                );
                change = replica_change(&current_deployment, &deployment);
            }
            TemplateStart::Decided(decided) => decision = Some(decided),
        }
    }

    let Some(decision) = decision else {
        gate.queue.leave(&me);
        if change == DeploymentChange::Scale {
            info!("Scaling Deployment {}/{}", namespace, name);
            api.patch(
                name,
                &PatchParams::default(),
                &Patch::Strategic(&build_scale_patch(&deployment)),
            )
            .await?;
            return Ok(RolloutStatus::None);
        }
        debug!(
            "Deployment {}/{} is up to date, skipping patch",
            namespace, name
        );
        return Ok(RolloutStatus::None);
    };

    if let RolloutDecision::Wait { blocker, .. } = &decision {
        // Logged at INFO when the instance joins the queue; a waiter is
        // reconciled again on every wake, which is not news.
        if rollout_queued(instance) {
            debug!(
                "Deployment {}/{} still has a pod template change queued behind Bind9Instance {}",
                namespace, name, blocker
            );
        } else {
            info!(
                "Deployment {}/{} has a pod template change queued behind Bind9Instance {}",
                namespace, name, blocker
            );
        }
        if replica_change(&current_deployment, &deployment) == DeploymentChange::Scale {
            api.patch(
                name,
                &PatchParams::default(),
                &Patch::Strategic(&build_scale_patch(&deployment)),
            )
            .await?;
        }
        return Ok(RolloutStatus::from_decision(&decision));
    }

    info!(
        "Patching Deployment {}/{} (rolls the pods)",
        namespace, name
    );
    let patched = match api
        .patch(
            name,
            &PatchParams::default(),
            &Patch::Strategic(&full_patch),
        )
        .await
    {
        Ok(patched) => patched,
        Err(e) => {
            gate.queue.release(&me);
            return Err(e.into());
        }
    };
    let outcome = gate.queue.finish_template_patch(
        &me,
        &decision,
        current_generation,
        patched.metadata.generation.unwrap_or_default(),
        fingerprint,
    );
    match outcome {
        PatchOutcome::Rolled(status) => Ok(status),
        PatchOutcome::NoOp => {
            // The drift check saw a difference the API server's defaulting
            // erases. Once per patch and generation: the queue remembers it.
            warn!(
                "Deployment {}/{}: the pod template patch for {} changed nothing (generation {} unchanged); treating the template as up to date",
                namespace,
                name,
                template_difference(&current_deployment, &deployment).unwrap_or("an unknown field"),
                current_generation
            );
            Ok(RolloutStatus::None)
        }
    }
}

/// A fingerprint of a Deployment patch, to recognise the same patch sent
/// again ([`crate::rollout::RolloutQueue::begin_template_change`]). Stable
/// within the process, which is as long as the queue lives.
fn patch_fingerprint(patch: &serde_json::Value) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    patch.to_string().hash(&mut hasher);
    hasher.finish()
}

/// Create or update the Service for BIND9
async fn create_or_update_service(
    client: &Client,
    namespace: &str,
    name: &str,
    instance: &Bind9Instance,
    cluster: Option<&Bind9Cluster>,
    cluster_provider: Option<&crate::crd::ClusterBind9Provider>,
) -> Result<()> {
    // Get custom service spec based on instance role from cluster (namespace-scoped or global)
    let role = instance.spec.role;
    let custom_spec = cluster
        .and_then(|c| c.spec.common.role_service(role))
        // Fall back to the global cluster if the namespace-scoped one sets none
        .or_else(|| cluster_provider.and_then(|gc| gc.spec.common.role_service(role)));

    // The same merged bindcar configuration the Deployment's sidecar is
    // built from, so the `http` port targets the port it listens on and a
    // cluster- or provider-level `serviceSpec` is applied.
    let bindcar_config = resolve_bindcar_config(instance, cluster, cluster_provider);
    let service = build_service(
        name,
        namespace,
        instance,
        bindcar_config.as_ref(),
        custom_spec,
    )?;
    let svc_api: Api<Service> = Api::namespaced(client.clone(), namespace);

    if let Ok(existing) = svc_api.get(name).await {
        // Service exists, update it (preserve clusterIP)
        info!("Updating Service {}/{}", namespace, name);
        let mut updated_service = service;
        if let Some(ref mut spec) = updated_service.spec {
            if let Some(ref existing_spec) = existing.spec {
                spec.cluster_ip.clone_from(&existing_spec.cluster_ip);
                spec.cluster_ips.clone_from(&existing_spec.cluster_ips);
            }
        }
        svc_api
            .replace(name, &PostParams::default(), &updated_service)
            .await?;
    } else {
        // Service doesn't exist, create it
        info!("Creating Service {}/{}", namespace, name);
        svc_api.create(&PostParams::default(), &service).await?;
    }

    Ok(())
}

/// Delete one child of an instance (finalizer path), treating "already
/// gone" as done.
///
/// A child that is already gone (HTTP 404) is what cleanup wants, so it
/// counts as success; any other error (403, 409, 429, 5xx, a transport
/// failure) is returned, so the finalizer stays and the deletion is retried
/// instead of orphaning the child.
///
/// # Errors
///
/// Returns every error other than not found, naming the child.
async fn delete_child<K>(api: &Api<K>, namespace: &str, name: &str) -> Result<()>
where
    K: kube::Resource<DynamicType = ()>
        + Clone
        + k8s_openapi::serde::de::DeserializeOwned
        + std::fmt::Debug,
{
    let kind = K::kind(&());
    let deleted = delete_if_present(api, name)
        .await
        .with_context(|| format!("Failed to delete {kind} {namespace}/{name}"))?;
    if deleted {
        info!("Deleted {} {}/{}", kind, namespace, name);
    } else {
        debug!("{} {}/{} already absent", kind, namespace, name);
    }
    Ok(())
}

/// The RNDC `Secret` the operator generated for an instance and so must
/// delete with it, if any.
///
/// Only the default-named key the operator auto-generated is deleted. A
/// `secretRef` Secret is the user's, even when it carries the default name;
/// an inline `secret` is garbage-collected through its owner reference; and a
/// key the pods mount under another name (chosen at cluster level) is not
/// this instance's to delete.
///
/// # Arguments
/// * `name` - The instance name
/// * `mounted` - The Secret the instance's Deployment mounts, when the
///   Deployment still exists
/// * `instance_rndc` - The instance's own RNDC configuration
///
/// # Returns
/// The name of the Secret to delete, or `None`.
#[must_use]
pub(super) fn generated_rndc_secret(
    name: &str,
    mounted: Option<&str>,
    instance_rndc: &crate::crd::RndcKeyConfig,
) -> Option<String> {
    if instance_rndc.secret_ref.is_some() || instance_rndc.secret.is_some() {
        return None;
    }
    let generated = crate::bind9_resources::default_rndc_secret_name(name);
    if mounted.is_some_and(|mounted| mounted != generated) {
        return None;
    }
    Some(generated)
}

/// Delete all Kubernetes resources for a `Bind9Instance`
///
/// Runs before the instance's finalizer is removed. A child that is already
/// gone counts as deleted; any other API error fails the cleanup so the
/// finalizer stays and the deletion is retried ([`delete_child`]).
///
/// # Errors
///
/// Returns an error if any child cannot be read or deleted.
pub(super) async fn delete_resources(client: &Client, instance: &Bind9Instance) -> Result<()> {
    let namespace = instance
        .namespace()
        .ok_or_else(|| anyhow::anyhow!("Bind9Instance {} has no namespace", instance.name_any()))?;
    let namespace = namespace.as_str();
    let name = instance.name_any();
    let name = name.as_str();

    // 1. Service
    let svc_api: Api<Service> = Api::namespaced(client.clone(), namespace);
    delete_child(&svc_api, namespace, name).await?;

    // 2. Deployment, read first: its rndc-key volume names the Secret the
    // pods mount, which decides whether step 4 deletes anything.
    let deploy_api: Api<Deployment> = Api::namespaced(client.clone(), namespace);
    let mounted_secret = deploy_api
        .get_opt(name)
        .await
        .with_context(|| format!("Failed to get Deployment {namespace}/{name}"))?
        .as_ref()
        .and_then(crate::bind9_resources::rndc_secret_name_from_deployment);
    delete_child(&deploy_api, namespace, name).await?;

    // 3. ConfigMap: a standalone instance's own. This path runs only for
    // instances no cluster manages; a cluster's shared ConfigMap is the
    // cluster's to delete, and a hand-made instance with a clusterRef has
    // no `{name}-config` (a 404 here).
    let cm_api: Api<ConfigMap> = Api::namespaced(client.clone(), namespace);
    let cm_name = format!("{name}-config");
    delete_child(&cm_api, namespace, &cm_name).await?;

    // 4. The RNDC Secret, only when the operator generated it
    // ([`generated_rndc_secret`]).
    let instance_rndc = resolve_full_rndc_config(instance, None);
    if let Some(secret_name) =
        generated_rndc_secret(name, mounted_secret.as_deref(), &instance_rndc)
    {
        let secret_api = SecretApi::namespaced(client.clone(), namespace, Actor::Bind9Instance);
        let secret_use = SecretUse::new(SecretPurpose::RndcKey, AuditReason::InstanceDeleted)
            .owned_by(format!("Bind9Instance {namespace}/{name}"));
        match secret_api.delete(&secret_name, &secret_use).await {
            Ok(()) => info!("Deleted Secret {namespace}/{secret_name}"),
            Err(e) if bindy_controller_sdk::kube_errors::is_not_found(&e) => {
                debug!("Secret {namespace}/{secret_name} already gone");
            }
            Err(e) => {
                return Err(anyhow::Error::from(e)
                    .context(format!("Failed to delete Secret {namespace}/{secret_name}")));
            }
        }
    }

    // 5. ServiceAccount, only when this instance owns it
    let sa_api: Api<ServiceAccount> = Api::namespaced(client.clone(), namespace);
    let sa_name = crate::constants::BIND9_SERVICE_ACCOUNT;
    let Some(sa) = sa_api
        .get_opt(sa_name)
        .await
        .with_context(|| format!("Failed to get ServiceAccount {namespace}/{sa_name}"))?
    else {
        debug!(
            "ServiceAccount {}/{} does not exist, nothing to delete",
            namespace, sa_name
        );
        return Ok(());
    };
    let is_owner = sa
        .metadata
        .owner_references
        .as_ref()
        .is_some_and(|owners| owners.iter().any(|owner| owner.name == name));
    if !is_owner {
        debug!(
            "ServiceAccount {}/{} is not owned by this instance, skipping deletion",
            namespace, sa_name
        );
        return Ok(());
    }
    delete_child(&sa_api, namespace, sa_name).await
}

/// Test-only re-exports of the private placement-convergence helpers.
///
/// Same rationale as `validate_user_pod_shape_for_test` below: these decide
/// whether a live Deployment gets a scheduling change and how that change is
/// expressed as a patch, so they need direct coverage, but they are not part
/// of the production API surface.
#[cfg(test)]
pub(super) fn build_init_containers_patch_for_test(desired: &Deployment) -> serde_json::Value {
    build_init_containers_patch(desired)
}

#[cfg(test)]
pub(super) fn build_volumes_patch_for_test(
    desired: &Deployment,
) -> (serde_json::Value, serde_json::Value) {
    build_volumes_patch(desired)
}

#[cfg(test)]
pub(super) fn deployment_needs_update_for_test(current: &Deployment, desired: &Deployment) -> bool {
    deployment_needs_update(current, desired)
}

#[cfg(test)]
pub(super) fn deployment_change_for_test(
    current: &Deployment,
    desired: &Deployment,
) -> DeploymentChange {
    deployment_change(current, desired)
}

#[cfg(test)]
pub(super) fn build_deployment_patch_for_test(desired: &Deployment) -> serde_json::Value {
    build_deployment_patch(desired)
}

#[cfg(test)]
pub(super) fn build_scale_patch_for_test(desired: &Deployment) -> serde_json::Value {
    build_scale_patch(desired)
}

#[cfg(test)]
pub(super) fn build_placement_patch_for_test(desired: &Deployment) -> serde_json::Value {
    build_placement_patch(desired)
}

#[cfg(test)]
pub(super) fn build_readiness_gates_patch_for_test(desired: &Deployment) -> serde_json::Value {
    build_readiness_gates_patch(desired)
}

/// Test-only re-export of the private `validate_user_pod_shape` helper.
///
/// Tests live in a sibling `_tests.rs` module (per project convention) and
/// would otherwise need to access the private function. Exporting an alias
/// keeps the production API surface unchanged.
#[cfg(test)]
pub(super) fn validate_user_pod_shape_for_test(
    instance: &Bind9Instance,
    cluster: Option<&Bind9Cluster>,
    cluster_provider: Option<&crate::crd::ClusterBind9Provider>,
) -> anyhow::Result<()> {
    validate_user_pod_shape(instance, cluster, cluster_provider)
}

/// Validate every user-supplied volume / volumeMount that would be merged
/// into the managed Pod spec.
///
/// Inspects `instance.spec.volumes` / `instance.spec.volume_mounts` plus the
/// inherited cluster-level fields (from either `Bind9Cluster.common` or
/// `ClusterBind9Provider.common`). Returns the first rejection encountered;
/// the caller surfaces it as a `Ready=False, Reason=InvalidPodSpec`
/// condition on the CR.
///
/// # Errors
///
/// Returns the underlying [`crate::safe_volume::VolumeRejection`] wrapped in
/// `anyhow::Error` so it composes with the rest of the reconciler.
fn validate_user_pod_shape(
    instance: &Bind9Instance,
    cluster: Option<&Bind9Cluster>,
    cluster_provider: Option<&crate::crd::ClusterBind9Provider>,
) -> anyhow::Result<()> {
    use crate::safe_volume::{
        validate_optional_user_volume_mounts, validate_optional_user_volumes,
    };

    // H2: DNSSEC keys mounted via `spec.dnssec.signing.keysFrom.secretRef`
    // are merged into the Pod outside the `spec.volumes` allow-list, so a
    // tenant could otherwise mount any Secret in the namespace (e.g. another
    // tenant's RNDC key). Validate the resolved signing config (the same one
    // `build_dnssec_key_volumes` mounts) against the user-secret prefix.
    let instance_config = instance.spec.config.as_ref();
    let cluster_global = cluster.and_then(|c| c.spec.common.global.as_ref());
    let provider_global = cluster_provider.and_then(|p| p.spec.common.global.as_ref());
    for global in [cluster_global, provider_global] {
        let Some(signing) =
            crate::bind9_resources::get_dnssec_signing_config(global, instance_config)
        else {
            continue;
        };
        if let Some(secret) = signing
            .keys_from
            .as_ref()
            .and_then(|k| k.secret_ref.as_ref())
        {
            crate::safe_volume::validate_dnssec_key_secret_name(&secret.name).with_context(
                || {
                    format!(
                        "Bind9Instance {} spec.dnssec.signing.keysFrom.secretRef",
                        instance.name_any()
                    )
                },
            )?;
        }
    }

    // Placement carries topology spreading only, so unlike volumes it is not a
    // privilege-escalation surface; these are correctness checks. The CRD
    // schema rejects most bad input at admission; this catches the rest, and
    // anything reaching a cluster still running an older CRD revision.
    // Validating every level, not just the winning one, means a user is told
    // about a bad block even when a more specific block currently shadows it.
    crate::placement::validate_optional_placement(instance.spec.placement.as_ref())
        .with_context(|| format!("Bind9Instance {} spec.placement", instance.name_any()))?;
    for (label, common) in [
        (
            cluster.map(|c| format!("Bind9Cluster {}", c.name_any())),
            cluster.map(|c| &c.spec.common),
        ),
        (
            cluster_provider.map(|p| format!("ClusterBind9Provider {}", p.name_any())),
            cluster_provider.map(|p| &p.spec.common),
        ),
    ] {
        let (Some(label), Some(common)) = (label, common) else {
            continue;
        };
        for &role in crate::crd::ServerRole::ALL {
            crate::placement::validate_optional_placement(common.role_placement(role))
                .with_context(|| format!("{label} spec.{}.placement", role.as_str()))?;
        }
    }

    // Instance-level fields.
    validate_optional_user_volumes(instance.spec.volumes.as_ref())
        .with_context(|| format!("Bind9Instance {} spec.volumes", instance.name_any()))?;
    validate_optional_user_volume_mounts(instance.spec.volume_mounts.as_ref())
        .with_context(|| format!("Bind9Instance {} spec.volumeMounts", instance.name_any()))?;

    // Cluster-level fields (inherited when the instance does not override).
    if let Some(c) = cluster {
        validate_optional_user_volumes(c.spec.common.volumes.as_ref()).with_context(|| {
            format!(
                "Bind9Cluster {}/{} spec.volumes",
                c.namespace().unwrap_or_default(),
                c.name_any(),
            )
        })?;
        validate_optional_user_volume_mounts(c.spec.common.volume_mounts.as_ref()).with_context(
            || {
                format!(
                    "Bind9Cluster {}/{} spec.volumeMounts",
                    c.namespace().unwrap_or_default(),
                    c.name_any(),
                )
            },
        )?;
    }
    if let Some(p) = cluster_provider {
        validate_optional_user_volumes(p.spec.common.volumes.as_ref())
            .with_context(|| format!("ClusterBind9Provider {} spec.volumes", p.name_any()))?;
        validate_optional_user_volume_mounts(p.spec.common.volume_mounts.as_ref())
            .with_context(|| format!("ClusterBind9Provider {} spec.volumeMounts", p.name_any()))?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "resources_tests.rs"]
mod resources_tests;
