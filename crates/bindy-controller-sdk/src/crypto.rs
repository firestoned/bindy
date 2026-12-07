// Copyright (c) 2025 Erick Bourgeois, firestoned
// SPDX-License-Identifier: Apache-2.0

//! The rustls crypto provider bindy uses.
//!
//! bindy runs on rustls with the *ring* provider and keeps aws-lc-rs out of
//! the graph (see the `reqwest` comment in the workspace `Cargo.toml`).
//! rustls 0.23.48 deprecates `rustls::crypto::ring::default_provider` because
//! ring has no post-quantum key exchange. Choosing a replacement (aws-lc-rs,
//! a post-quantum provider layered over ring, or waiting for ring) is the
//! open ADR in roadmap 28 Phase 2. Until it is decided, every caller goes
//! through [`ring_provider`], so the deprecation is acknowledged in exactly
//! one place and the provider swap is a one-function change.

use rustls::crypto::CryptoProvider;

/// The rustls `CryptoProvider` backed by *ring*.
///
/// Install it process-wide with `ring_provider().install_default()`, or pass
/// it to `ClientConfig::builder_with_provider`.
#[must_use]
// Stopgap until the roadmap 28 Phase 2 crypto-provider ADR: ring has no
// ML-KEM, which is the reason rustls deprecated this constructor.
#[allow(deprecated)]
pub fn ring_provider() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}

#[cfg(test)]
#[path = "crypto_tests.rs"]
mod crypto_tests;
