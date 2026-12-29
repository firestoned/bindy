// Copyright (c) 2025 Erick Bourgeois, firestoned
// SPDX-License-Identifier: Apache-2.0

//! Types and constants for BIND9 management.

/// RNDC key data for authentication.
#[derive(Clone)]
pub struct RndcKeyData {
    /// Key name (typically the instance name)
    pub name: String,
    /// HMAC algorithm
    pub algorithm: crate::crd::RndcAlgorithm,
    /// Base64-encoded secret key
    pub secret: String,
}

// Custom Debug implementation to prevent logging the secret in cleartext
impl std::fmt::Debug for RndcKeyData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RndcKeyData")
            .field("name", &self.name)
            .field("algorithm", &self.algorithm)
            .field("secret", &"<redacted>")
            .finish()
    }
}

/// Path to the projected `ServiceAccount` token minted with the `bindcar`
/// audience (see `deploy/operator/deployment.yaml`).
///
/// bindcar `0.7.0` verifies the token's `status.audiences` against
/// `BIND_TOKEN_AUDIENCES` (default `bindcar`), so the operator must present a
/// token whose audience is `bindcar` rather than the default API-server
/// audience. It is the only token the operator sends to bindcar: there is no
/// fallback to the API-server-audience token, which carries the operator's RBAC.
pub const BINDCAR_TOKEN_PATH: &str = "/var/run/secrets/bindcar/token";

/// Parameters for creating SRV records.
///
/// Contains the priority, weight, port, and target required for SRV records.
#[derive(Clone)]
pub struct SRVRecordData {
    /// Priority of the target host (lower is higher priority)
    pub priority: i32,
    /// Relative weight for records with the same priority
    pub weight: i32,
    /// TCP or UDP port on which the service is found
    pub port: i32,
    /// Canonical hostname of the machine providing the service
    pub target: String,
    /// Time to live in seconds
    pub ttl: Option<i32>,
}

/// Parameters for creating PTR records.
///
/// Contains the canonical hostname target required for PTR (reverse DNS) records.
#[derive(Clone)]
pub struct PTRRecordData {
    /// Canonical hostname the address points to (FQDN ending with a dot)
    pub target: String,
    /// Time to live in seconds
    pub ttl: Option<i32>,
}

#[cfg(test)]
#[path = "types_tests.rs"]
mod types_tests;
