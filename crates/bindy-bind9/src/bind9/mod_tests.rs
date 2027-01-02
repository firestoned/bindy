// Copyright (c) 2025 Erick Bourgeois, firestoned
// SPDX-License-Identifier: Apache-2.0

//! Unit tests for `Bind9Manager`.

#[cfg(test)]
#[allow(unexpected_cfgs)]
mod tests {
    use crate::bind9::Bind9Manager;

    /// Install the ring TLS crypto provider for this test process.
    ///
    /// `Bind9Manager::new()` builds a `reqwest` client, and reqwest is compiled
    /// with `rustls-no-provider` (so bindy stays ring-only and never pulls in
    /// aws-lc-sys). reqwest therefore relies on the process-default
    /// `CryptoProvider`, which `main.rs` installs at startup but unit tests do
    /// not. Install it here; `install_default` returns `Err` once a provider is
    /// already set, so calling it from every test is safe and idempotent.
    fn ensure_crypto_provider() {
        let _ = bindy_controller_sdk::crypto::provider().install_default();
    }

    #[test]
    fn the_bindcar_token_is_read_from_the_projected_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("token");
        std::fs::write(&path, "projected-bindcar-token").expect("write token");

        let token = Bind9Manager::read_bindcar_token(path.to_str().expect("utf-8 path"))
            .expect("token file is readable");
        assert_eq!(token, "projected-bindcar-token");
    }

    #[test]
    fn a_missing_bindcar_token_is_an_error_naming_the_path() {
        // No fallback to the API-audience ServiceAccount token: that token
        // carries the operator's full RBAC and must never be sent to a sidecar.
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("absent-token");
        let path = path.to_str().expect("utf-8 path");

        let err = Bind9Manager::read_bindcar_token(path)
            .expect_err("a missing projected token must not fall back to another token");
        assert!(
            format!("{err:#}").contains(path),
            "the error must name the missing file: {err:#}"
        );
    }

    #[test]
    fn test_bind9_manager_creation() {
        ensure_crypto_provider();
        let manager = Bind9Manager::new();
        // Verify manager can be created
        let debug_output = format!("{manager:?}");
        assert!(debug_output.starts_with("Bind9Manager"));
        assert!(debug_output.contains("client"));
        assert!(debug_output.contains("token"));
    }

    #[test]
    fn test_bind9_manager_default() {
        ensure_crypto_provider();
        let manager = Bind9Manager::new();
        // Verify default implementation works
        let debug_output = format!("{manager:?}");
        assert!(debug_output.starts_with("Bind9Manager"));
    }

    // =====================================================
    // ServiceAccount token cache (stale-token fix)
    // =====================================================

    #[test]
    fn test_token_cache_fresh_within_ttl() {
        let read_at = std::time::Instant::now();
        let now = read_at + std::time::Duration::from_secs(1);

        assert!(
            super::super::is_token_cache_fresh(read_at, now),
            "a just-read token must be served from cache"
        );
    }

    #[test]
    fn test_token_cache_stale_after_ttl() {
        let read_at = std::time::Instant::now();
        let now = read_at + std::time::Duration::from_secs(super::super::TOKEN_CACHE_TTL_SECS + 1);

        assert!(
            !super::super::is_token_cache_fresh(read_at, now),
            "a token older than the TTL must be re-read from disk"
        );
    }

    #[test]
    fn test_token_cache_ttl_well_below_projected_token_expiry() {
        // deploy/operator/deployment.yaml projects the bindcar-audience token
        // with expirationSeconds: 3600 and kubelet rewrites the file at ~80%
        // of that lifetime. The cache TTL must stay well below the rotation
        // window so the operator never presents an expired token.
        let projected_token_expiry_secs: u64 = 3600;
        assert!(super::super::TOKEN_CACHE_TTL_SECS * 2 < projected_token_expiry_secs);
    }

    /// Build a Deployment whose bindcar container has auth disabled
    /// (no `BIND_ALLOWED_SERVICE_ACCOUNTS` env var).
    fn deployment_without_auth_env() -> k8s_openapi::api::apps::v1::Deployment {
        use k8s_openapi::api::apps::v1::{Deployment, DeploymentSpec};
        use k8s_openapi::api::core::v1::{Container, PodSpec, PodTemplateSpec};

        Deployment {
            spec: Some(DeploymentSpec {
                template: PodTemplateSpec {
                    spec: Some(PodSpec {
                        containers: vec![Container {
                            name: crate::constants::CONTAINER_NAME_BINDCAR.to_string(),
                            env: None,
                            ..Default::default()
                        }],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn test_get_token_none_when_auth_disabled() {
        ensure_crypto_provider();
        let manager = Bind9Manager::new_with_deployment(
            std::sync::Arc::new(deployment_without_auth_env()),
            "test-instance".to_string(),
            "bindy-system".to_string(),
        );

        assert!(!manager.is_auth_enabled());
        assert_eq!(
            manager.get_token(),
            None,
            "auth-disabled instances must never present a token"
        );
    }

    // =====================================================
    // HTTP client timeouts
    // =====================================================

    #[tokio::test]
    async fn test_http_client_request_times_out_on_unresponsive_server() {
        ensure_crypto_provider();

        // A server that accepts connections but never responds: without a
        // request timeout, this hangs a reconcile task forever.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test listener");
        let addr = listener.local_addr().expect("listener address");
        let server = tokio::spawn(async move {
            let mut held_sockets = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held_sockets.push(stream); // hold the connection open, never reply
            }
        });

        let client = super::super::build_http_client_with_timeouts(
            std::time::Duration::from_millis(500),
            std::time::Duration::from_millis(500),
        )
        .expect("HTTP client with timeouts builds");

        let result = client
            .get(format!("http://{addr}/api/v1/server/status"))
            .send()
            .await;

        server.abort();

        let err = result.expect_err("request to an unresponsive server must fail");
        assert!(err.is_timeout(), "expected a timeout error, got: {err}");
    }

    /// Every manager shares one bindcar HTTP client (and its connection
    /// pool): one is created per instance per reconcile, and each used to
    /// build its own.
    #[tokio::test]
    async fn managers_share_one_http_client() {
        ensure_crypto_provider();
        let _managers = [
            Bind9Manager::new(),
            Bind9Manager::new_for_instance("a".into(), "dns".into()),
            Bind9Manager::new_for_instance("b".into(), "dns".into()),
        ];
        assert_eq!(
            super::super::HTTP_CLIENT_BUILDS.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the shared client is built exactly once per process"
        );
    }

    /// If the timeout-bounded client cannot be built, the manager must fail
    /// every request rather than fall back to a client with no timeouts (which
    /// would reintroduce the indefinite hang the timeouts exist to prevent).
    #[tokio::test]
    async fn test_manager_with_unbuildable_http_client_fails_requests() {
        let manager = Bind9Manager::from_client_result(
            Err(anyhow::anyhow!("builder exploded")),
            None,
            None,
            None,
        );

        let err = manager
            .resolve_client()
            .await
            .expect_err("no untimed fallback client may be handed out");
        assert!(
            format!("{err:#}").contains("builder exploded"),
            "the build failure must be surfaced: {err:#}"
        );
    }

    /// A manager built for an instance without a Deployment in the store still
    /// knows the instance's namespace (bug B15a).
    #[test]
    fn test_new_for_instance_keeps_the_namespace() {
        ensure_crypto_provider();
        let manager = Bind9Manager::new_for_instance("inst".to_string(), "dns".to_string());

        assert_eq!(manager.instance_namespace(), Some("dns"));
        assert!(
            manager.is_auth_enabled(),
            "without a Deployment, auth is assumed enabled"
        );
    }
}

// ---------------------------------------------------------------------------
// TLS transport plumbing (ADR-0004)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tls_transport_tests {
    use crate::bind9::Bind9Manager;
    use crate::crd::{BindcarTlsConfig, CaBundleKeyRef, CaBundleSource};

    /// See the note on the identically named helper above: reqwest is built
    /// with `rustls-no-provider`, so a provider must be installed before any
    /// client is constructed. Idempotent.
    fn ensure_crypto_provider() {
        let _ = bindy_controller_sdk::crypto::provider().install_default();
    }

    fn tls(enabled: bool) -> BindcarTlsConfig {
        BindcarTlsConfig {
            enabled: Some(enabled),
            secret_name: Some("bindcar-tls".into()),
            ca_bundle: Some(CaBundleSource {
                config_map_ref: Some(CaBundleKeyRef {
                    name: "bindcar-ca".into(),
                    key: None,
                }),
                secret_ref: None,
            }),
            server_name: None,
            reload_interval_seconds: None,
        }
    }

    /// A manager with no TLS configuration behaves exactly as before.
    #[test]
    fn test_manager_without_tls_uses_plaintext() {
        ensure_crypto_provider();
        let m = Bind9Manager::new();
        assert!(!m.tls_enabled());
        assert_eq!(m.qualify_server("10.1.2.3:8080"), "http://10.1.2.3:8080");
    }

    /// `enabled: false` is an explicit opt-out and must match "absent".
    #[test]
    fn test_manager_with_tls_disabled_uses_plaintext() {
        ensure_crypto_provider();
        let m = Bind9Manager::new().with_tls(Some(tls(false)));
        assert!(!m.tls_enabled());
        assert_eq!(m.qualify_server("10.1.2.3:8080"), "http://10.1.2.3:8080");
    }

    /// Enabling TLS is what actually moves the operator onto https. Every call
    /// site passes a bare `ip:port`, so this is the switch.
    #[test]
    fn test_manager_with_tls_enabled_qualifies_https() {
        ensure_crypto_provider();
        let m = Bind9Manager::new().with_tls(Some(tls(true)));
        assert!(m.tls_enabled());
        assert_eq!(m.qualify_server("10.1.2.3:8080"), "https://10.1.2.3:8080");
    }

    /// An endpoint that already carries a scheme is never rewritten, so an
    /// operator can override per-endpoint without fighting the flag.
    #[test]
    fn test_manager_never_rewrites_an_explicit_scheme() {
        ensure_crypto_provider();
        let on = Bind9Manager::new().with_tls(Some(tls(true)));
        let off = Bind9Manager::new();
        assert_eq!(on.qualify_server("http://h:8080"), "http://h:8080");
        assert_eq!(off.qualify_server("https://h:8443"), "https://h:8443");
    }

    /// With TLS off, resolving the client must not touch the Kubernetes API or
    /// fail for want of one — the plaintext path stays completely independent.
    #[tokio::test]
    async fn test_resolve_client_without_tls_needs_no_kube_client() {
        ensure_crypto_provider();
        let m = Bind9Manager::new();
        assert!(
            m.resolve_client().await.is_ok(),
            "plaintext must not require a kube client"
        );
    }

    /// With TLS on but no kube client to read the CA bundle with, the manager
    /// must fail rather than silently fall back to the plaintext client. A
    /// fallback would send the token in the clear on a deployment the operator
    /// believes is encrypted.
    #[tokio::test]
    async fn test_resolve_client_fails_closed_without_a_kube_client() {
        ensure_crypto_provider();
        let m = Bind9Manager::new().with_tls(Some(tls(true)));
        let err = m
            .resolve_client()
            .await
            .expect_err("TLS without a way to read the CA bundle must fail");
        assert!(
            err.to_string().to_lowercase().contains("ca")
                || err.to_string().to_lowercase().contains("kube"),
            "error should say why: {err}"
        );
    }

    /// TLS enabled with no CA bundle configured is a configuration error, not a
    /// reason to trust the system roots.
    #[tokio::test]
    async fn test_resolve_client_requires_a_ca_bundle() {
        ensure_crypto_provider();
        let mut cfg = tls(true);
        cfg.ca_bundle = None;
        let m = Bind9Manager::new().with_tls(Some(cfg));
        assert!(m.resolve_client().await.is_err());
    }

    fn unreachable_kube_client() -> kube::Client {
        let config =
            kube::Config::new("http://127.0.0.1:9".parse().expect("valid unreachable URL"));
        kube::Client::try_from(config).expect("client builds without connecting")
    }

    /// Without the instance namespace the CA bundle location is unknown. The
    /// manager must say so, not silently read the bundle from `default`.
    #[tokio::test]
    async fn test_resolve_client_without_namespace_does_not_read_default() {
        ensure_crypto_provider();
        let m = Bind9Manager::new()
            .with_tls(Some(tls(true)))
            .with_kube_client(unreachable_kube_client());

        let err = m
            .resolve_client()
            .await
            .expect_err("no namespace must fail closed");
        let msg = format!("{err:#}");
        assert!(msg.contains("namespace"), "error should say why: {msg}");
        assert!(
            !msg.contains("default/"),
            "must not have tried the default namespace: {msg}"
        );
    }

    /// The CA bundle is read from the instance's own namespace.
    #[tokio::test]
    async fn test_ca_bundle_is_read_from_the_instance_namespace() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        ensure_crypto_provider();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/namespaces/dns/configmaps/bindcar-ca"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "apiVersion": "v1",
                "kind": "ConfigMap",
                "metadata": {"name": "bindcar-ca", "namespace": "dns"},
                "data": {"other-key": "x"},
            })))
            .mount(&server)
            .await;
        let config = kube::Config::new(server.uri().parse().expect("mock server uri"));
        let kube_client = kube::Client::try_from(config).expect("client from mock config");

        let m = Bind9Manager::new_for_instance("inst".to_string(), "dns".to_string())
            .with_tls(Some(tls(true)))
            .with_kube_client(kube_client);

        let err = m
            .resolve_client()
            .await
            .expect_err("the fixture ConfigMap has no ca.crt key");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("dns/bindcar-ca has no key"),
            "the ConfigMap must be read from the instance namespace: {msg}"
        );
    }
}

// ---------------------------------------------------------------------------
// Per-pod transport (ADR-0034)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod per_pod_transport_tests {
    use crate::bind9::Bind9Manager;
    use crate::crd::{BindcarTlsConfig, CaBundleKeyRef, CaBundleSource};
    use std::collections::HashMap;

    fn ensure_crypto_provider() {
        let _ = bindy_controller_sdk::crypto::provider().install_default();
    }

    fn tls(enabled: bool) -> BindcarTlsConfig {
        BindcarTlsConfig {
            enabled: Some(enabled),
            secret_name: Some("bindcar-tls".into()),
            ca_bundle: Some(CaBundleSource {
                config_map_ref: Some(CaBundleKeyRef {
                    name: "bindcar-ca".into(),
                    key: None,
                }),
                secret_ref: None,
            }),
            server_name: None,
            reload_interval_seconds: None,
        }
    }

    /// 10.0.0.1 serves TLS, 10.0.0.2 plaintext, fd00::1 TLS.
    fn transports() -> HashMap<String, bool> {
        HashMap::from([
            ("10.0.0.1".to_string(), true),
            ("10.0.0.2".to_string(), false),
            ("fd00::1".to_string(), true),
        ])
    }

    /// The 2027-01-02 deadlock: TLS on in the spec, primaries not rolled yet.
    /// The operator must speak plaintext to the pods that still serve it.
    #[test]
    fn tls_on_in_the_spec_reaches_an_unrolled_pod_over_http() {
        ensure_crypto_provider();
        let m = Bind9Manager::new()
            .with_tls(Some(tls(true)))
            .with_pod_transports(transports());

        assert_eq!(m.qualify_server("10.0.0.2:8080"), "http://10.0.0.2:8080");
        assert_eq!(m.qualify_server("10.0.0.1:8080"), "https://10.0.0.1:8080");
    }

    /// Turning TLS off: `enabled: false` with the CA kept. Pods still serving
    /// TLS are reached over https until they roll.
    #[test]
    fn tls_off_in_the_spec_reaches_an_unrolled_tls_pod_over_https() {
        ensure_crypto_provider();
        let m = Bind9Manager::new()
            .with_tls(Some(tls(false)))
            .with_pod_transports(transports());

        assert_eq!(m.qualify_server("10.0.0.1:8080"), "https://10.0.0.1:8080");
        assert_eq!(m.qualify_server("10.0.0.2:8080"), "http://10.0.0.2:8080");
    }

    /// A pod the cache does not know keeps the instance's rule.
    #[test]
    fn an_unknown_pod_follows_the_spec() {
        ensure_crypto_provider();
        let on = Bind9Manager::new()
            .with_tls(Some(tls(true)))
            .with_pod_transports(transports());
        let off = Bind9Manager::new().with_pod_transports(transports());

        assert_eq!(on.qualify_server("10.9.9.9:8080"), "https://10.9.9.9:8080");
        assert_eq!(off.qualify_server("10.9.9.9:8080"), "http://10.9.9.9:8080");
    }

    /// An explicit scheme still wins over the pod (ADR-0004).
    #[test]
    fn an_explicit_scheme_is_kept() {
        ensure_crypto_provider();
        let m = Bind9Manager::new().with_pod_transports(transports());

        assert_eq!(
            m.qualify_server("http://10.0.0.1:8080"),
            "http://10.0.0.1:8080"
        );
        assert_eq!(
            m.qualify_server("https://10.0.0.2:8080"),
            "https://10.0.0.2:8080"
        );
    }

    #[test]
    fn an_ipv6_endpoint_is_matched_to_its_pod() {
        ensure_crypto_provider();
        let m = Bind9Manager::new().with_pod_transports(transports());

        assert!(m.endpoint_uses_tls("[fd00::1]:8080"));
        assert_eq!(m.qualify_server("[fd00::1]:8080"), "https://[fd00::1]:8080");
    }

    /// A plaintext pod needs no CA and no Kubernetes client, even with TLS on.
    #[tokio::test]
    async fn a_plaintext_pod_gets_the_plain_client_while_tls_is_on() {
        ensure_crypto_provider();
        let m = Bind9Manager::new()
            .with_tls(Some(tls(true)))
            .with_pod_transports(transports());

        assert!(m.resolve_client_for("10.0.0.2:8080").await.is_ok());
    }

    /// A TLS pod with no CA anywhere in the spec fails, naming the fix; it is
    /// never reached over plaintext.
    #[tokio::test]
    async fn a_tls_pod_without_a_ca_in_the_spec_fails_closed() {
        ensure_crypto_provider();
        let m = Bind9Manager::new().with_pod_transports(transports());

        let err = m
            .resolve_client_for("10.0.0.1:8080")
            .await
            .expect_err("a TLS pod without a trust anchor must fail");
        let msg = format!("{err:#}");
        assert!(msg.contains("caBundle"), "{msg}");
        assert!(msg.contains("enabled: false"), "{msg}");
    }

    /// With `enabled: false` the CA bundle is still read, from the instance
    /// namespace, for pods that serve TLS.
    #[tokio::test]
    async fn the_ca_is_read_for_a_tls_pod_while_tls_is_off() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        ensure_crypto_provider();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/namespaces/dns/configmaps/bindcar-ca"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "apiVersion": "v1",
                "kind": "ConfigMap",
                "metadata": {"name": "bindcar-ca", "namespace": "dns"},
                "data": {"other-key": "x"},
            })))
            .mount(&server)
            .await;
        let config = kube::Config::new(server.uri().parse().expect("mock server uri"));
        let kube_client = kube::Client::try_from(config).expect("client from mock config");

        let m = Bind9Manager::new_for_instance("inst".to_string(), "dns".to_string())
            .with_tls(Some(tls(false)))
            .with_kube_client(kube_client)
            .with_pod_transports(transports());

        let err = m
            .resolve_client_for("10.0.0.1:8080")
            .await
            .expect_err("the fixture ConfigMap has no ca.crt key");
        assert!(
            format!("{err:#}").contains("dns/bindcar-ca has no key"),
            "the TLS client must be built from the spec's CA: {err:#}"
        );
    }
}
