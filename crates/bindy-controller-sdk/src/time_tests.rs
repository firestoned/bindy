// Copyright (c) 2025 Erick Bourgeois, firestoned
// SPDX-License-Identifier: Apache-2.0

//! Unit tests for `time.rs`

#[cfg(test)]
mod tests {
    use crate::time::now_rfc3339;
    use k8s_openapi::jiff::{SignedDuration, Timestamp};

    /// The tolerance between two reads of the clock in one test.
    const CLOCK_TOLERANCE_SECS: i64 = 5;

    #[test]
    fn test_now_rfc3339_parses_back_to_now() {
        let before = Timestamp::now();
        let parsed: Timestamp = now_rfc3339().parse().expect("RFC 3339");
        let drift = parsed.duration_since(before);
        assert!(drift >= SignedDuration::ZERO, "{drift}");
        assert!(
            drift < SignedDuration::from_secs(CLOCK_TOLERANCE_SECS),
            "{drift}"
        );
    }

    /// Kubernetes writes `metav1.Time` in UTC with a `Z` suffix; bindy's
    /// string timestamps follow the same convention.
    #[test]
    fn test_now_rfc3339_is_utc_with_z_suffix() {
        assert!(now_rfc3339().ends_with('Z'));
    }

    /// Values chrono wrote before the jiff move (`+00:00` offset, nanosecond
    /// fraction) are still in live objects and must keep parsing.
    #[test]
    fn test_chrono_written_timestamps_still_parse() {
        let legacy = "2026-10-06T12:00:00.123456789+00:00";
        let parsed: Timestamp = legacy.parse().expect("legacy RFC 3339");
        assert_eq!(parsed.to_string(), "2026-10-06T12:00:00.123456789Z");
    }
}
