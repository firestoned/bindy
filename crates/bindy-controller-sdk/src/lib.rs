// Copyright (c) 2025 Erick Bourgeois, firestoned
// SPDX-License-Identifier: Apache-2.0

//! # bindy-controller-sdk: the shared controller framework
//!
//! What every bindy controller needs and none of them owns (ADR-0009):
//! error handling and retry policy, status helpers, retry and
//! backoff, paginated LISTs, the rate-limited client, namespace scoping and
//! Prometheus metrics. It depends only on `bindy-api`; no controller crate
//! and no BIND9 code.
//!
//! ## Modules
//!
//! - [`context`] - The shared `Context`, `Stores` and the record-kind registry
//! - [`crypto`] - The process's rustls crypto provider (ring; roadmap 28 Phase 2)
//! - [`error`] - [`error::ReconcileError`], [`error::error_policy`] and the
//!   retry and convergence actions a reconcile returns (ADR-0016)
//! - [`retry`] - Kubernetes and HTTP retry, reconcile backoff
//! - [`status`] - Status condition helpers
//! - [`pagination`] - Paginated LIST helpers
//! - [`resources`] - Create-or-update, delete-if-present and owner-reference helpers
//! - [`rrset_claim`] - Whether an RRset is still claimed by another live record
//!   (bug-211, ADR-0022)
//! - [`rate_limit`] - The client-side rate-limited Kubernetes client (ADR-0005)
//! - [`request_timeout`] - The deadline on non-watch Kubernetes API requests (ADR-0014)
//! - [`namespace_scope`] - Cluster-wide or per-namespace watch scope
//! - [`leader`] - Leader election over a Kubernetes `Lease`
//! - [`shutdown`] - The draining shutdown signal and the controller supervisor
//! - [`reconcile`] - Timing and metrics around one reconcile; success awaits
//!   the next change, a scheduled wake is capped (ADR-0016)
//! - [`finalizers`] - Adding, removing and honouring finalizers, for both scopes
//! - [`kube_errors`] - Classifying Kubernetes API errors by status code (404, 409)
//! - [`metrics`] - Prometheus metrics
//! - [`time`] - Wall-clock timestamps for status and annotations (jiff)
//! - [`watch`] - The shared watch layer: one watch and cache per kind and namespace

pub mod audit;
pub mod context;
pub mod crypto;
pub mod error;
pub mod finalizers;
pub mod kube_errors;
pub mod leader;
pub mod metrics;
pub mod namespace_scope;
pub mod pagination;
pub mod rate_limit;
pub mod reconcile;
pub mod request_timeout;
pub mod resources;
pub mod retry;
pub mod rrset_claim;
pub mod rrset_conflict;
pub mod shutdown;
pub mod status;
pub mod time;
pub mod watch;

#[cfg(test)]
mod status_tests;

#[cfg(test)]
mod test_api;
