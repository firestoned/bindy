// Copyright (c) 2025 Erick Bourgeois, firestoned
// SPDX-License-Identifier: Apache-2.0

//! # bindy-api: the Bindy API surface
//!
//! The leaf crate of the Bindy workspace (ADR-0009): the Custom Resource
//! Definition types and the constants, labels, selectors and status reasons
//! that describe them. It has no dependency on any other workspace crate, so
//! editing a CRD type rebuilds only the crates that use it.
//!
//! ## Modules
//!
//! - [`crd`] - Custom Resource Definition types for DNS resources
//! - [`crd_schema`] - The CRDs as shipped, without the schema formats Kubernetes drops
//! - [`constants`] - Operator-wide constants
//! - [`labels`] - Label, annotation and finalizer keys
//! - [`record_kinds`] - The record-kind table: every DNS record kind, declared once (ADR-0020)
//! - [`selector`] - Label selector matching utilities
//! - [`status_reasons`] - Status condition reasons
//!
//! The `crdgen` and `crddoc` binaries, which regenerate
//! `deploy/operator/crds/` and the API reference, build only with the
//! `crdgen` feature.

pub mod constants;
pub mod crd;
pub mod crd_schema;
pub mod labels;
pub mod record_kinds;
pub mod selector;
pub mod status_reasons;
pub mod yaml;

#[cfg(test)]
mod crd_schema_tests;
#[cfg(test)]
mod crd_tests;
#[cfg(test)]
mod status_reasons_tests;
#[cfg(test)]
mod yaml_tests;
