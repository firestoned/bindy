// Copyright (c) 2025 Erick Bourgeois, firestoned
// SPDX-License-Identifier: Apache-2.0

//! The rustls crypto provider bindy uses.
//!
//! bindy runs on rustls with the *aws-lc-rs* provider, the only crypto
//! backend in the graph (ADR-0033, which supersedes the ring-only choice).
//! Its default key exchange groups lead with the hybrid post-quantum
//! `X25519MLKEM768`, which bindcar's TLS listener requires (bindcar ADR-0003),
//! and keep classical `X25519` so peers without ML-KEM (kube API servers
//! today) still negotiate: hybrid is offered first, never forced.
//!
//! Every caller goes through [`provider`]: the process-default install in
//! `main.rs`, the bindcar client's `ClientConfig` and certificate verifier,
//! and the test harnesses. A provider change is therefore a one-function
//! change, and the tests pin the cipher suites and the first key exchange
//! group so it cannot happen silently.

use rustls::crypto::CryptoProvider;

/// The rustls `CryptoProvider` backed by *aws-lc-rs*.
///
/// Its first key exchange group is `X25519MLKEM768`. Install it process-wide
/// with `provider().install_default()`, or pass it to
/// `ClientConfig::builder_with_provider`.
#[must_use]
pub fn provider() -> CryptoProvider {
    rustls::crypto::aws_lc_rs::default_provider()
}

#[cfg(test)]
#[path = "crypto_tests.rs"]
mod crypto_tests;
