// Copyright (c) 2025 Erick Bourgeois, firestoned
// SPDX-License-Identifier: Apache-2.0

//! Unit tests for `crypto.rs`

#[cfg(test)]
mod tests {
    use crate::crypto::ring_provider;

    #[test]
    fn test_ring_provider_offers_cipher_suites() {
        assert!(!ring_provider().cipher_suites.is_empty());
    }

    #[test]
    fn test_ring_provider_offers_key_exchange_groups() {
        assert!(!ring_provider().kx_groups.is_empty());
    }

    #[test]
    fn test_ring_provider_verifies_signatures() {
        assert!(!ring_provider()
            .signature_verification_algorithms
            .all
            .is_empty());
    }

    /// The provider must still be the ring one: the cipher suites match
    /// rustls' ring table one for one, so swapping providers (roadmap 28
    /// Phase 2) is a visible, reviewed change, never a side effect.
    #[test]
    fn test_ring_provider_is_the_ring_cipher_suite_table() {
        let suites: Vec<_> = ring_provider()
            .cipher_suites
            .iter()
            .map(|s| s.suite())
            .collect();
        let ring: Vec<_> = rustls::crypto::ring::DEFAULT_CIPHER_SUITES
            .iter()
            .map(|s| s.suite())
            .collect();
        assert_eq!(suites, ring);
    }

    #[test]
    fn test_ring_provider_builds_a_client_config() {
        let config =
            rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(ring_provider()))
                .with_safe_default_protocol_versions();
        assert!(config.is_ok());
    }
}
