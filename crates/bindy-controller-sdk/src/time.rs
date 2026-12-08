// Copyright (c) 2025 Erick Bourgeois, firestoned
// SPDX-License-Identifier: Apache-2.0

//! Wall-clock timestamps for status fields and annotations.
//!
//! bindy uses jiff for time, through the `k8s_openapi::jiff` re-export so it
//! always moves in lockstep with the `metav1.Time` type kube uses. String
//! timestamps (`lastTransitionTime`, `lastUpdated`, rotation and reconcile
//! annotations) are RFC 3339 in UTC with a `Z` suffix, as Kubernetes writes
//! them. jiff also parses the `+00:00` form chrono wrote before, so values
//! already stored in live objects keep reading correctly.

use k8s_openapi::jiff::Timestamp;

/// The current instant as an RFC 3339 UTC string (`2026-12-07T13:00:00.5Z`).
///
/// The fraction carries only the digits it needs; whole seconds have none.
#[must_use]
pub fn now_rfc3339() -> String {
    Timestamp::now().to_string()
}

#[cfg(test)]
#[path = "time_tests.rs"]
mod time_tests;
