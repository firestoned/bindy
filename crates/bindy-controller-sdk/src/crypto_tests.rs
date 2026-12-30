// Copyright (c) 2025 Erick Bourgeois, firestoned
// SPDX-License-Identifier: Apache-2.0

//! Unit tests for `crypto.rs`

#[cfg(test)]
mod tests {
    use crate::crypto::provider;
    use rustls::NamedGroup;

    #[test]
    fn test_provider_offers_cipher_suites() {
        assert!(!provider().cipher_suites.is_empty());
    }

    #[test]
    fn test_provider_verifies_signatures() {
        assert!(!provider().signature_verification_algorithms.all.is_empty());
    }

    /// ADR-0033: the first key share bindy offers is the hybrid
    /// X25519MLKEM768 group, so a PQC-only bindcar (bindcar ADR-0003) and any
    /// hybrid-capable kube API server negotiate post-quantum key exchange.
    #[test]
    fn test_provider_prefers_x25519mlkem768() {
        let groups: Vec<NamedGroup> = provider().kx_groups.iter().map(|g| g.name()).collect();
        assert_eq!(
            groups.first(),
            Some(&NamedGroup::X25519MLKEM768),
            "first kx group must be X25519MLKEM768, got {groups:?}"
        );
    }

    /// Hybrid is negotiated, not forced: classical X25519 stays on offer so
    /// kube API servers without ML-KEM still complete the handshake.
    #[test]
    fn test_provider_keeps_classical_x25519_for_fallback() {
        assert!(provider()
            .kx_groups
            .iter()
            .any(|g| g.name() == NamedGroup::X25519));
    }

    /// The provider is the aws-lc-rs one: the cipher suites match rustls'
    /// aws-lc-rs table one for one, so a provider change is a visible,
    /// reviewed change (ADR-0033), never a side effect.
    #[test]
    fn test_provider_is_the_aws_lc_rs_cipher_suite_table() {
        let suites: Vec<_> = provider().cipher_suites.iter().map(|s| s.suite()).collect();
        let aws_lc: Vec<_> = rustls::crypto::aws_lc_rs::DEFAULT_CIPHER_SUITES
            .iter()
            .map(|s| s.suite())
            .collect();
        assert_eq!(suites, aws_lc);
    }

    #[test]
    fn test_provider_builds_a_client_config() {
        let config = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(provider()))
            .with_safe_default_protocol_versions();
        assert!(config.is_ok());
    }
}
