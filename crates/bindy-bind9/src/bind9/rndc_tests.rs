// Copyright (c) 2025 Erick Bourgeois, firestoned
// SPDX-License-Identifier: Apache-2.0

//! Tests for RNDC key generation and parsing.

#[cfg(test)]
mod tests {
    use crate::bind9::{Bind9Manager, RndcKeyData};
    use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
    use std::collections::BTreeMap;

    #[test]
    fn test_generate_rndc_key() {
        let key = Bind9Manager::generate_rndc_key();

        // Verify key has correct algorithm
        assert_eq!(key.algorithm, crate::crd::RndcAlgorithm::HmacSha256);

        // Verify secret is base64 encoded
        assert!(!key.secret.is_empty());
        assert!(BASE64.decode(&key.secret).is_ok());

        // Verify secret is 32 bytes (256 bits) when decoded
        let decoded = BASE64.decode(&key.secret).unwrap();
        assert_eq!(decoded.len(), 32);
    }

    #[test]
    fn test_generate_rndc_key_uniqueness() {
        let key1 = Bind9Manager::generate_rndc_key();
        let key2 = Bind9Manager::generate_rndc_key();

        // Verify each generated key is unique
        assert_ne!(key1.secret, key2.secret);
    }

    #[test]
    fn test_create_rndc_secret_data() {
        let key = RndcKeyData {
            name: "test-instance".to_string(),
            algorithm: crate::crd::RndcAlgorithm::HmacSha256,
            secret: "dGVzdHNlY3JldA==".to_string(),
        };

        let secret_data = Bind9Manager::create_rndc_secret_data(&key);

        // Verify all fields are present
        assert_eq!(
            secret_data.get("key-name"),
            Some(&"test-instance".to_string())
        );
        assert_eq!(
            secret_data.get("algorithm"),
            Some(&"hmac-sha256".to_string())
        );
        assert_eq!(
            secret_data.get("secret"),
            Some(&"dGVzdHNlY3JldA==".to_string())
        );
        // Verify rndc.key file content is generated
        assert!(secret_data.contains_key("rndc.key"));
        let rndc_key_content = secret_data.get("rndc.key").unwrap();
        assert!(rndc_key_content.contains("key \"test-instance\" {"));
        assert!(rndc_key_content.contains("algorithm hmac-sha256;"));
        assert!(rndc_key_content.contains("secret \"dGVzdHNlY3JldA==\";"));
        assert_eq!(secret_data.len(), 4);
    }

    #[test]
    fn test_parse_rndc_secret_data() {
        let mut data = BTreeMap::new();
        data.insert("key-name".to_string(), b"bind9-primary".to_vec());
        data.insert("algorithm".to_string(), b"hmac-sha256".to_vec());
        data.insert("secret".to_string(), b"dGVzdHNlY3JldA==".to_vec());

        let key = Bind9Manager::parse_rndc_secret_data(&data).unwrap();

        assert_eq!(key.name, "bind9-primary");
        assert_eq!(key.algorithm, crate::crd::RndcAlgorithm::HmacSha256);
        assert_eq!(key.secret, "dGVzdHNlY3JldA==");
    }

    #[test]
    fn test_parse_rndc_secret_data_missing_all_fields() {
        let data = BTreeMap::new();

        let result = Bind9Manager::parse_rndc_secret_data(&data);

        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("rndc.key"));
    }

    #[test]
    fn test_parse_rndc_secret_data_from_rndc_key_file() {
        // Test parsing external secret with only rndc.key field
        let rndc_key_content = r#"key "bindy-operator" {
    algorithm hmac-sha256;
    secret "dGVzdHNlY3JldA==";
};
"#;
        let mut data = BTreeMap::new();
        data.insert("rndc.key".to_string(), rndc_key_content.as_bytes().to_vec());

        let key = Bind9Manager::parse_rndc_secret_data(&data).unwrap();

        assert_eq!(key.name, "bindy-operator");
        assert_eq!(key.algorithm, crate::crd::RndcAlgorithm::HmacSha256);
        assert_eq!(key.secret, "dGVzdHNlY3JldA==");
    }

    #[test]
    fn test_parse_rndc_secret_data_prefers_metadata_fields() {
        // If both formats are present (operator-generated secret), prefer metadata fields
        let rndc_key_content = r#"key "wrong-name" {
    algorithm hmac-sha1;
    secret "wrongsecret==";
};
"#;
        let mut data = BTreeMap::new();
        data.insert("key-name".to_string(), b"correct-name".to_vec());
        data.insert("algorithm".to_string(), b"hmac-sha256".to_vec());
        data.insert("secret".to_string(), b"correctsecret==".to_vec());
        data.insert("rndc.key".to_string(), rndc_key_content.as_bytes().to_vec());

        let key = Bind9Manager::parse_rndc_secret_data(&data).unwrap();

        // Should use metadata fields, not parse rndc.key
        assert_eq!(key.name, "correct-name");
        assert_eq!(key.algorithm, crate::crd::RndcAlgorithm::HmacSha256);
        assert_eq!(key.secret, "correctsecret==");
    }

    #[test]
    fn test_parse_rndc_secret_data_invalid_utf8() {
        let mut data = BTreeMap::new();
        data.insert("key-name".to_string(), vec![0xFF, 0xFE, 0xFD]); // Invalid UTF-8
        data.insert("algorithm".to_string(), b"hmac-sha256".to_vec());
        data.insert("secret".to_string(), b"dGVzdHNlY3JldA==".to_vec());

        let result = Bind9Manager::parse_rndc_secret_data(&data);

        assert!(result.is_err());
    }

    #[test]
    fn test_round_trip_rndc_key_secret_data() {
        // Generate a key
        let mut original_key = Bind9Manager::generate_rndc_key();
        original_key.name = "test-instance".to_string();

        // Convert to secret data
        let secret_data = Bind9Manager::create_rndc_secret_data(&original_key);

        // Convert secret data to bytes (simulating k8s Secret storage)
        let mut byte_data = BTreeMap::new();
        for (k, v) in secret_data {
            byte_data.insert(k, v.into_bytes());
        }

        // Parse back
        let parsed_key = Bind9Manager::parse_rndc_secret_data(&byte_data).unwrap();

        // Verify round-trip
        assert_eq!(original_key.name, parsed_key.name);
        assert_eq!(original_key.algorithm, parsed_key.algorithm);
        assert_eq!(original_key.secret, parsed_key.secret);
    }

    #[test]
    fn test_generate_multiple_keys_with_names() {
        let names = vec!["primary", "secondary", "backup"];
        let mut keys = Vec::new();

        for name in names {
            let mut key = Bind9Manager::generate_rndc_key();
            key.name = name.to_string();
            keys.push(key);
        }

        // Verify all keys have unique secrets
        for i in 0..keys.len() {
            for j in (i + 1)..keys.len() {
                assert_ne!(keys[i].secret, keys[j].secret);
            }
        }

        // Verify names are set correctly
        assert_eq!(keys[0].name, "primary");
        assert_eq!(keys[1].name, "secondary");
        assert_eq!(keys[2].name, "backup");
    }

    #[test]
    fn test_hmac_sha256_algorithm() {
        let key = Bind9Manager::generate_rndc_key();
        assert_eq!(key.algorithm, crate::crd::RndcAlgorithm::HmacSha256);
    }

    #[test]
    fn test_base64_secret_encoding() {
        let key = Bind9Manager::generate_rndc_key();

        // Decode the secret
        let decoded = BASE64.decode(&key.secret).unwrap();

        // Re-encode it
        let reencoded = BASE64.encode(&decoded);

        // Should match original
        assert_eq!(key.secret, reencoded);
    }

    #[test]
    fn test_secret_data_btreemap_ordering() {
        let key = RndcKeyData {
            name: "instance".to_string(),
            algorithm: crate::crd::RndcAlgorithm::HmacSha256,
            secret: "c2VjcmV0".to_string(),
        };

        let data = Bind9Manager::create_rndc_secret_data(&key);

        // BTreeMap should have keys in sorted order
        let keys: Vec<&String> = data.keys().collect();
        assert_eq!(keys, vec!["algorithm", "key-name", "rndc.key", "secret"]);
    }

    // Tests for all supported RNDC algorithms
    #[test]
    fn test_parse_rndc_secret_data_all_algorithms() {
        use crate::crd::RndcAlgorithm;

        // hmac-sha1 is intentionally omitted — rejected at parse time to match
        // bindcar 0.7.0 (see test_parse_rndc_secret_data_rejects_hmac_sha1).
        let algorithms = vec![
            ("hmac-sha224", RndcAlgorithm::HmacSha224),
            ("hmac-sha256", RndcAlgorithm::HmacSha256),
            ("hmac-sha384", RndcAlgorithm::HmacSha384),
            ("hmac-sha512", RndcAlgorithm::HmacSha512),
        ];

        for (algo_str, expected_algo) in algorithms {
            let mut data = BTreeMap::new();
            data.insert("key-name".to_string(), b"test-key".to_vec());
            data.insert("algorithm".to_string(), algo_str.as_bytes().to_vec());
            data.insert("secret".to_string(), b"dGVzdHNlY3JldA==".to_vec());

            let key = Bind9Manager::parse_rndc_secret_data(&data).unwrap();

            assert_eq!(key.algorithm, expected_algo);
            assert_eq!(key.name, "test-key");
            assert_eq!(key.secret, "dGVzdHNlY3JldA==");
        }
    }

    #[test]
    fn test_parse_rndc_secret_data_rejects_hmac_md5() {
        // H4: hmac-md5 must be rejected with a clear error pointing at the
        // RFC 8945 deprecation rather than silently allowed.
        let mut data = BTreeMap::new();
        data.insert("key-name".to_string(), b"legacy-key".to_vec());
        data.insert("algorithm".to_string(), b"hmac-md5".to_vec());
        data.insert("secret".to_string(), b"dGVzdHNlY3JldA==".to_vec());

        let result = Bind9Manager::parse_rndc_secret_data(&data);

        assert!(result.is_err(), "hmac-md5 must be rejected");
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("hmac-md5") && err.contains("deprecated"),
            "error should explain the deprecation, got: {err}"
        );
    }

    #[test]
    fn test_parse_rndc_secret_data_rejects_hmac_sha1() {
        // bindcar 0.7.0 rejects SHA-1 HMAC keys in addition to MD5. bindy must
        // fail-closed at parse time so a legacy hmac-sha1 Secret never reaches
        // bindcar (where it would be refused) or the TSIG signer.
        let mut data = BTreeMap::new();
        data.insert("key-name".to_string(), b"legacy-key".to_vec());
        data.insert("algorithm".to_string(), b"hmac-sha1".to_vec());
        data.insert("secret".to_string(), b"dGVzdHNlY3JldA==".to_vec());

        let result = Bind9Manager::parse_rndc_secret_data(&data);

        assert!(result.is_err(), "hmac-sha1 must be rejected");
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("hmac-sha1") && err.contains("SHA-1"),
            "error should name the rejected SHA-1 algorithm, got: {err}"
        );
    }

    #[test]
    fn test_parse_rndc_key_file_rejects_hmac_sha1() {
        // The external rndc.key file path must also reject SHA-1.
        let rndc_key_content = r#"key "legacy" {
    algorithm hmac-sha1;
    secret "dGVzdHNlY3JldA==";
};
"#;
        let mut data = BTreeMap::new();
        data.insert("rndc.key".to_string(), rndc_key_content.as_bytes().to_vec());

        let result = Bind9Manager::parse_rndc_secret_data(&data);

        assert!(result.is_err(), "hmac-sha1 in rndc.key must be rejected");
        assert!(result.unwrap_err().to_string().contains("SHA-1"));
    }

    #[test]
    fn test_parse_rndc_secret_data_unsupported_algorithm() {
        let mut data = BTreeMap::new();
        data.insert("key-name".to_string(), b"test-key".to_vec());
        data.insert("algorithm".to_string(), b"hmac-unsupported".to_vec());
        data.insert("secret".to_string(), b"dGVzdHNlY3JldA==".to_vec());

        let result = Bind9Manager::parse_rndc_secret_data(&data);

        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(err_msg.contains("Unsupported RNDC algorithm"));
        assert!(err_msg.contains("hmac-unsupported"));
    }

    #[test]
    fn test_parse_rndc_secret_data_invalid_utf8_in_algorithm() {
        let mut data = BTreeMap::new();
        data.insert("key-name".to_string(), b"test-key".to_vec());
        data.insert("algorithm".to_string(), vec![0xFF, 0xFE, 0xFD]); // Invalid UTF-8
        data.insert("secret".to_string(), b"dGVzdHNlY3JldA==".to_vec());

        let result = Bind9Manager::parse_rndc_secret_data(&data);

        assert!(result.is_err());
    }

    #[test]
    fn test_parse_rndc_secret_data_invalid_utf8_in_secret() {
        let mut data = BTreeMap::new();
        data.insert("key-name".to_string(), b"test-key".to_vec());
        data.insert("algorithm".to_string(), b"hmac-sha256".to_vec());
        data.insert("secret".to_string(), vec![0xFF, 0xFE, 0xFD]); // Invalid UTF-8

        let result = Bind9Manager::parse_rndc_secret_data(&data);

        assert!(result.is_err());
    }

    #[test]
    fn test_parse_rndc_secret_data_empty_key_name() {
        let mut data = BTreeMap::new();
        data.insert("key-name".to_string(), b"".to_vec()); // Empty key name
        data.insert("algorithm".to_string(), b"hmac-sha256".to_vec());
        data.insert("secret".to_string(), b"dGVzdHNlY3JldA==".to_vec());

        let key = Bind9Manager::parse_rndc_secret_data(&data).unwrap();

        assert_eq!(key.name, "");
    }

    #[test]
    fn test_parse_rndc_secret_data_empty_secret() {
        let mut data = BTreeMap::new();
        data.insert("key-name".to_string(), b"test-key".to_vec());
        data.insert("algorithm".to_string(), b"hmac-sha256".to_vec());
        data.insert("secret".to_string(), b"".to_vec()); // Empty secret

        let key = Bind9Manager::parse_rndc_secret_data(&data).unwrap();

        assert_eq!(key.secret, "");
    }

    #[test]
    fn test_create_rndc_secret_data_all_algorithms() {
        use crate::crd::RndcAlgorithm;

        // hmac-sha1 omitted: create still serializes the enum, but the value is
        // rejected on parse (bindcar 0.7.0), so it is not a supported end-to-end
        // algorithm. Its `as_str()` mapping is covered by crd_tests.
        let algorithms = vec![
            (RndcAlgorithm::HmacSha224, "hmac-sha224"),
            (RndcAlgorithm::HmacSha256, "hmac-sha256"),
            (RndcAlgorithm::HmacSha384, "hmac-sha384"),
            (RndcAlgorithm::HmacSha512, "hmac-sha512"),
        ];

        for (algorithm, expected_str) in algorithms {
            let key = RndcKeyData {
                name: "test-instance".to_string(),
                algorithm: algorithm.clone(),
                secret: "dGVzdHNlY3JldA==".to_string(),
            };

            let secret_data = Bind9Manager::create_rndc_secret_data(&key);

            assert_eq!(
                secret_data.get("algorithm"),
                Some(&expected_str.to_string())
            );
            assert_eq!(
                secret_data.get("key-name"),
                Some(&"test-instance".to_string())
            );
        }
    }

    #[test]
    fn test_generate_rndc_key_produces_valid_base64() {
        for _ in 0..10 {
            let key = Bind9Manager::generate_rndc_key();

            // Verify secret is valid base64
            let decoded = BASE64.decode(&key.secret).expect("Should be valid base64");

            // Verify it's exactly 32 bytes
            assert_eq!(decoded.len(), 32);

            // Verify it doesn't contain only zeros (extremely unlikely but possible)
            assert!(decoded.iter().any(|&b| b != 0));
        }
    }

    #[test]
    fn test_rndc_key_data_name_with_special_characters() {
        let key = RndcKeyData {
            name: "bind9-primary_01.example-cluster".to_string(),
            algorithm: crate::crd::RndcAlgorithm::HmacSha256,
            secret: "dGVzdA==".to_string(),
        };

        let secret_data = Bind9Manager::create_rndc_secret_data(&key);
        let mut byte_data = BTreeMap::new();
        for (k, v) in secret_data {
            byte_data.insert(k, v.into_bytes());
        }

        let parsed = Bind9Manager::parse_rndc_secret_data(&byte_data).unwrap();

        assert_eq!(parsed.name, "bind9-primary_01.example-cluster");
    }

    #[test]
    fn test_rndc_key_data_very_long_name() {
        let long_name = "a".repeat(253); // DNS label max length
        let key = RndcKeyData {
            name: long_name.clone(),
            algorithm: crate::crd::RndcAlgorithm::HmacSha512,
            secret: "dGVzdA==".to_string(),
        };

        let secret_data = Bind9Manager::create_rndc_secret_data(&key);
        let mut byte_data = BTreeMap::new();
        for (k, v) in secret_data {
            byte_data.insert(k, v.into_bytes());
        }

        let parsed = Bind9Manager::parse_rndc_secret_data(&byte_data).unwrap();

        assert_eq!(parsed.name, long_name);
    }

    #[test]
    fn test_rndc_key_data_unicode_in_name() {
        let key = RndcKeyData {
            name: "bind9-主要".to_string(), // Chinese characters
            algorithm: crate::crd::RndcAlgorithm::HmacSha256,
            secret: "dGVzdA==".to_string(),
        };

        let secret_data = Bind9Manager::create_rndc_secret_data(&key);
        let mut byte_data = BTreeMap::new();
        for (k, v) in secret_data {
            byte_data.insert(k, v.into_bytes());
        }

        let parsed = Bind9Manager::parse_rndc_secret_data(&byte_data).unwrap();

        assert_eq!(parsed.name, "bind9-主要");
    }

    #[test]
    fn test_round_trip_all_algorithms() {
        use crate::crd::RndcAlgorithm;

        // HMAC-MD5 and HMAC-SHA1 are intentionally omitted — both are rejected
        // at parse time (RFC 8945 §10 / bindcar 0.7.0), so they cannot round-trip.
        let algorithms = vec![
            RndcAlgorithm::HmacSha224,
            RndcAlgorithm::HmacSha256,
            RndcAlgorithm::HmacSha384,
            RndcAlgorithm::HmacSha512,
        ];

        for algorithm in algorithms {
            let original_key = RndcKeyData {
                name: "test-instance".to_string(),
                algorithm: algorithm.clone(),
                secret: "dGVzdHNlY3JldA==".to_string(),
            };

            let secret_data = Bind9Manager::create_rndc_secret_data(&original_key);
            let mut byte_data = BTreeMap::new();
            for (k, v) in secret_data {
                byte_data.insert(k, v.into_bytes());
            }

            let parsed_key = Bind9Manager::parse_rndc_secret_data(&byte_data).unwrap();

            assert_eq!(original_key.name, parsed_key.name);
            assert_eq!(original_key.algorithm, parsed_key.algorithm);
            assert_eq!(original_key.secret, parsed_key.secret);
        }
    }

    #[test]
    fn test_parse_rndc_secret_data_with_extra_fields() {
        let mut data = BTreeMap::new();
        data.insert("key-name".to_string(), b"test-key".to_vec());
        data.insert("algorithm".to_string(), b"hmac-sha256".to_vec());
        data.insert("secret".to_string(), b"dGVzdHNlY3JldA==".to_vec());
        data.insert("extra-field".to_string(), b"should-be-ignored".to_vec());
        data.insert("another-extra".to_string(), b"also-ignored".to_vec());

        // Should succeed and ignore extra fields
        let key = Bind9Manager::parse_rndc_secret_data(&data).unwrap();

        assert_eq!(key.name, "test-key");
        assert_eq!(key.algorithm, crate::crd::RndcAlgorithm::HmacSha256);
        assert_eq!(key.secret, "dGVzdHNlY3JldA==");
    }

    #[test]
    fn test_generate_rndc_key_no_name_by_default() {
        let key = Bind9Manager::generate_rndc_key();

        // Generated keys should have empty name by default
        assert_eq!(key.name, "");
    }

    #[test]
    fn test_rndc_secret_with_special_base64_characters() {
        // Test secrets with all valid base64 characters including +, /, and =
        let special_secrets = vec![
            "AAAA++++////====",
            "a1b2c3d4e5f6g7h8i9j0k1l2m3n4o5p6",
            "dGVzdC90ZXN0K3Rlc3Q9dGVzdA==",
        ];

        for secret in special_secrets {
            let key = RndcKeyData {
                name: "test".to_string(),
                algorithm: crate::crd::RndcAlgorithm::HmacSha256,
                secret: secret.to_string(),
            };

            let secret_data = Bind9Manager::create_rndc_secret_data(&key);
            let mut byte_data = BTreeMap::new();
            for (k, v) in secret_data {
                byte_data.insert(k, v.into_bytes());
            }

            let parsed = Bind9Manager::parse_rndc_secret_data(&byte_data).unwrap();

            assert_eq!(parsed.secret, secret);
        }
    }

    // ========================================================================
    // Rotation Annotation Tests
    // ========================================================================

    #[test]
    fn test_create_rndc_secret_with_annotations_no_rotation() {
        use k8s_openapi::jiff::Timestamp;

        let key_data = RndcKeyData {
            name: "test-instance".to_string(),
            algorithm: crate::crd::RndcAlgorithm::HmacSha256,
            secret: "dGVzdHNlY3JldA==".to_string(),
        };

        let created_at = Timestamp::now();
        let secret = crate::bind9::rndc::create_rndc_secret_with_annotations(
            "bindy-system",
            "test-rndc-key",
            &key_data,
            created_at,
            None, // No rotation
            0,
        )
        .expect("valid rotation interval");

        // Verify basic Secret structure
        assert_eq!(secret.metadata.name, Some("test-rndc-key".to_string()));
        assert_eq!(secret.metadata.namespace, Some("bindy-system".to_string()));

        // Verify annotations
        let annotations = secret.metadata.annotations.as_ref().unwrap();
        assert!(annotations.contains_key(crate::constants::ANNOTATION_RNDC_CREATED_AT));
        assert!(!annotations.contains_key(crate::constants::ANNOTATION_RNDC_ROTATE_AT)); // No rotation
        assert_eq!(
            annotations.get(crate::constants::ANNOTATION_RNDC_ROTATION_COUNT),
            Some(&"0".to_string())
        );

        // Verify Secret data contains RNDC key
        let data = secret.data.as_ref().unwrap();
        assert!(data.contains_key("key-name"));
        assert!(data.contains_key("algorithm"));
        assert!(data.contains_key("secret"));
        assert!(data.contains_key("rndc.key"));
    }

    #[test]
    fn test_create_rndc_secret_with_annotations_with_rotation() {
        use k8s_openapi::jiff::Timestamp;
        use std::time::Duration;

        let key_data = RndcKeyData {
            name: "test-instance".to_string(),
            algorithm: crate::crd::RndcAlgorithm::HmacSha256,
            secret: "dGVzdHNlY3JldA==".to_string(),
        };

        let created_at = Timestamp::now();
        let rotate_after = Duration::from_secs(30 * 24 * 3600); // 30 days
        let secret = crate::bind9::rndc::create_rndc_secret_with_annotations(
            "bindy-system",
            "test-rndc-key",
            &key_data,
            created_at,
            Some(rotate_after),
            5, // Fifth rotation
        )
        .expect("valid rotation interval");

        // Verify annotations
        let annotations = secret.metadata.annotations.as_ref().unwrap();
        assert!(annotations.contains_key(crate::constants::ANNOTATION_RNDC_CREATED_AT));
        assert!(annotations.contains_key(crate::constants::ANNOTATION_RNDC_ROTATE_AT)); // Rotation enabled
        assert_eq!(
            annotations.get(crate::constants::ANNOTATION_RNDC_ROTATION_COUNT),
            Some(&"5".to_string())
        );

        // Verify rotate_at is in the future (created_at + 30 days)
        let created_str = annotations
            .get(crate::constants::ANNOTATION_RNDC_CREATED_AT)
            .unwrap();
        let rotate_str = annotations
            .get(crate::constants::ANNOTATION_RNDC_ROTATE_AT)
            .unwrap();

        let created_parsed: Timestamp = created_str.parse().unwrap();
        let rotate_parsed: Timestamp = rotate_str.parse().unwrap();

        // rotate_at should be exactly 30 days after created_at
        let expected_rotate_at =
            created_parsed + k8s_openapi::jiff::SignedDuration::from_secs(30 * 24 * 3600);
        assert_eq!(rotate_parsed, expected_rotate_at);
    }

    #[test]
    fn test_parse_rotation_annotations_complete() {
        use k8s_openapi::jiff::Timestamp;
        use std::collections::BTreeMap;

        let created_at = Timestamp::now();
        let rotate_at = created_at + k8s_openapi::jiff::SignedDuration::from_hours(30 * 24);

        let mut annotations = BTreeMap::new();
        annotations.insert(
            crate::constants::ANNOTATION_RNDC_CREATED_AT.to_string(),
            created_at.to_string(),
        );
        annotations.insert(
            crate::constants::ANNOTATION_RNDC_ROTATE_AT.to_string(),
            rotate_at.to_string(),
        );
        annotations.insert(
            crate::constants::ANNOTATION_RNDC_ROTATION_COUNT.to_string(),
            "3".to_string(),
        );

        let result = crate::bind9::rndc::parse_rotation_annotations(&annotations);
        assert!(result.is_ok());

        let (parsed_created, parsed_rotate, count) = result.unwrap();
        assert_eq!(parsed_created.to_string(), created_at.to_string());
        assert_eq!(parsed_rotate.unwrap().to_string(), rotate_at.to_string());
        assert_eq!(count, 3);
    }

    #[test]
    fn test_parse_rotation_annotations_no_rotation() {
        use k8s_openapi::jiff::Timestamp;
        use std::collections::BTreeMap;

        let created_at = Timestamp::now();

        let mut annotations = BTreeMap::new();
        annotations.insert(
            crate::constants::ANNOTATION_RNDC_CREATED_AT.to_string(),
            created_at.to_string(),
        );
        annotations.insert(
            crate::constants::ANNOTATION_RNDC_ROTATION_COUNT.to_string(),
            "0".to_string(),
        );
        // No rotate_at annotation

        let result = crate::bind9::rndc::parse_rotation_annotations(&annotations);
        assert!(result.is_ok());

        let (parsed_created, parsed_rotate, count) = result.unwrap();
        assert_eq!(parsed_created.to_string(), created_at.to_string());
        assert!(parsed_rotate.is_none());
        assert_eq!(count, 0);
    }

    /// Secrets annotated before the jiff move carry chrono's `+00:00` form
    /// with a nanosecond fraction; the operator must keep reading them, or
    /// every existing RNDC key would stop rotating after the upgrade.
    #[test]
    fn test_parse_rotation_annotations_reads_chrono_written_values() {
        use k8s_openapi::jiff::Timestamp;
        use std::collections::BTreeMap;

        let mut annotations = BTreeMap::new();
        annotations.insert(
            crate::constants::ANNOTATION_RNDC_CREATED_AT.to_string(),
            "2026-10-06T12:00:00.123456789+00:00".to_string(),
        );
        annotations.insert(
            crate::constants::ANNOTATION_RNDC_ROTATE_AT.to_string(),
            "2026-11-05T12:00:00.123456789+00:00".to_string(),
        );

        let (created, rotate, count) =
            crate::bind9::rndc::parse_rotation_annotations(&annotations).expect("legacy values");
        let expected_created: Timestamp = "2026-10-06T12:00:00.123456789Z".parse().unwrap();
        let expected_rotate: Timestamp = "2026-11-05T12:00:00.123456789Z".parse().unwrap();
        assert_eq!(created, expected_created);
        assert_eq!(rotate, Some(expected_rotate));
        assert_eq!(count, 0);
    }

    /// New annotations are written in UTC with a `Z` suffix and round-trip
    /// through the parser unchanged.
    #[test]
    fn test_create_rndc_secret_annotations_are_utc_z_and_round_trip() {
        use k8s_openapi::jiff::Timestamp;
        use std::time::Duration;

        let key_data = RndcKeyData {
            name: "test-instance".to_string(),
            algorithm: crate::crd::RndcAlgorithm::HmacSha256,
            secret: "dGVzdHNlY3JldA==".to_string(),
        };
        let created_at = Timestamp::now();
        let secret = crate::bind9::rndc::create_rndc_secret_with_annotations(
            "bindy-system",
            "test-rndc-key",
            &key_data,
            created_at,
            Some(Duration::from_secs(3600)),
            0,
        )
        .expect("valid rotation interval");

        let annotations = secret.metadata.annotations.as_ref().unwrap();
        for key in [
            crate::constants::ANNOTATION_RNDC_CREATED_AT,
            crate::constants::ANNOTATION_RNDC_ROTATE_AT,
        ] {
            assert!(
                annotations[key].ends_with('Z'),
                "{key}: {}",
                annotations[key]
            );
        }
        let (created, _, _) =
            crate::bind9::rndc::parse_rotation_annotations(annotations).expect("round trip");
        assert_eq!(created, created_at);
    }

    /// A rotation interval past what a timestamp can hold is an error, not
    /// a panic in the reconciler.
    #[test]
    fn test_create_rndc_secret_rejects_an_unrepresentable_rotation_interval() {
        use k8s_openapi::jiff::Timestamp;
        use std::time::Duration;

        let key_data = RndcKeyData {
            name: "test-instance".to_string(),
            algorithm: crate::crd::RndcAlgorithm::HmacSha256,
            secret: "dGVzdHNlY3JldA==".to_string(),
        };
        let result = crate::bind9::rndc::create_rndc_secret_with_annotations(
            "bindy-system",
            "test-rndc-key",
            &key_data,
            Timestamp::now(),
            Some(Duration::from_secs(u64::MAX)),
            0,
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_rotation_annotations_missing_created_at() {
        use std::collections::BTreeMap;

        let annotations = BTreeMap::new();

        let result = crate::bind9::rndc::parse_rotation_annotations(&annotations);
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("created-at annotation"));
    }

    #[test]
    fn test_parse_rotation_annotations_invalid_timestamp() {
        use std::collections::BTreeMap;

        let mut annotations = BTreeMap::new();
        annotations.insert(
            crate::constants::ANNOTATION_RNDC_CREATED_AT.to_string(),
            "not-a-valid-timestamp".to_string(),
        );

        let result = crate::bind9::rndc::parse_rotation_annotations(&annotations);
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_rotation_annotations_invalid_count() {
        use k8s_openapi::jiff::Timestamp;
        use std::collections::BTreeMap;

        let mut annotations = BTreeMap::new();
        annotations.insert(
            crate::constants::ANNOTATION_RNDC_CREATED_AT.to_string(),
            Timestamp::now().to_string(),
        );
        annotations.insert(
            crate::constants::ANNOTATION_RNDC_ROTATION_COUNT.to_string(),
            "not-a-number".to_string(),
        );

        let result = crate::bind9::rndc::parse_rotation_annotations(&annotations);
        assert!(result.is_err());
    }

    #[test]
    fn test_is_rotation_due_past_timestamp() {
        use k8s_openapi::jiff::Timestamp;

        let past_time = Timestamp::now() - k8s_openapi::jiff::SignedDuration::from_hours(1);
        let now = Timestamp::now();

        assert!(crate::bind9::rndc::is_rotation_due(Some(past_time), now));
    }

    #[test]
    fn test_is_rotation_due_future_timestamp() {
        use k8s_openapi::jiff::Timestamp;

        let future_time = Timestamp::now() + k8s_openapi::jiff::SignedDuration::from_hours(1);
        let now = Timestamp::now();

        assert!(!crate::bind9::rndc::is_rotation_due(Some(future_time), now));
    }

    #[test]
    fn test_is_rotation_due_no_rotate_at() {
        use k8s_openapi::jiff::Timestamp;

        let now = Timestamp::now();

        // No rotate_at means rotation is disabled
        assert!(!crate::bind9::rndc::is_rotation_due(None, now));
    }

    #[test]
    fn test_is_rotation_due_exact_time() {
        use k8s_openapi::jiff::Timestamp;

        let now = Timestamp::now();

        // Rotation at exactly current time should be considered due
        assert!(crate::bind9::rndc::is_rotation_due(Some(now), now));
    }

    // =====================================================
    // rndc.key file comment handling
    // =====================================================

    #[test]
    fn test_parse_rndc_key_file_ignores_hash_comment_lines() {
        // A leading `#` comment that mentions `key "..."` must not poison the
        // parsed key name (a poisoned name causes TSIG NOTAUTH on every update).
        let rndc_key_content = r#"# rndc key "docs-example"
# secret "ZmFrZXNlY3JldA==" is only documented here
key "real-key" {
    algorithm hmac-sha256;
    secret "dGVzdHNlY3JldA==";
};
"#;
        let mut data = BTreeMap::new();
        data.insert("rndc.key".to_string(), rndc_key_content.as_bytes().to_vec());

        let key = Bind9Manager::parse_rndc_secret_data(&data).unwrap();

        assert_eq!(key.name, "real-key");
        assert_eq!(key.algorithm, crate::crd::RndcAlgorithm::HmacSha256);
        assert_eq!(key.secret, "dGVzdHNlY3JldA==");
    }

    #[test]
    fn test_parse_rndc_key_file_ignores_slash_comment_lines() {
        let rndc_key_content = r#"// key "commented-out" {
//     algorithm hmac-sha512;
//     secret "ZmFrZXNlY3JldA==";
// };
key "slash-key" {
    algorithm hmac-sha256;
    secret "dGVzdHNlY3JldA==";
};
"#;
        let mut data = BTreeMap::new();
        data.insert("rndc.key".to_string(), rndc_key_content.as_bytes().to_vec());

        let key = Bind9Manager::parse_rndc_secret_data(&data).unwrap();

        assert_eq!(key.name, "slash-key");
        assert_eq!(key.algorithm, crate::crd::RndcAlgorithm::HmacSha256);
        assert_eq!(key.secret, "dGVzdHNlY3JldA==");
    }

    #[test]
    fn test_parse_rndc_key_file_ignores_block_comments() {
        let rndc_key_content = r#"/*
 * key "block-commented" {
 *     algorithm hmac-sha384;
 *     secret "ZmFrZXNlY3JldA==";
 * };
 */
key "block-key" {
    algorithm hmac-sha256;
    secret "dGVzdHNlY3JldA==";
};
"#;
        let mut data = BTreeMap::new();
        data.insert("rndc.key".to_string(), rndc_key_content.as_bytes().to_vec());

        let key = Bind9Manager::parse_rndc_secret_data(&data).unwrap();

        assert_eq!(key.name, "block-key");
        assert_eq!(key.algorithm, crate::crd::RndcAlgorithm::HmacSha256);
        assert_eq!(key.secret, "dGVzdHNlY3JldA==");
    }

    #[test]
    fn test_parse_rndc_key_file_ignores_single_line_block_comment() {
        let rndc_key_content = r#"/* key "inline-commented" */
key "inline-key" {
    algorithm hmac-sha256;
    secret "dGVzdHNlY3JldA==";
};
"#;
        let mut data = BTreeMap::new();
        data.insert("rndc.key".to_string(), rndc_key_content.as_bytes().to_vec());

        let key = Bind9Manager::parse_rndc_secret_data(&data).unwrap();

        assert_eq!(key.name, "inline-key");
        assert_eq!(key.secret, "dGVzdHNlY3JldA==");
    }

    #[test]
    fn test_parse_rndc_key_file_only_comments_is_error() {
        // A file with nothing but comments must fail to parse, not silently
        // produce a key from comment text.
        let rndc_key_content = r#"# key "ghost" {
#     algorithm hmac-sha256;
#     secret "ZmFrZXNlY3JldA==";
# };
"#;
        let mut data = BTreeMap::new();
        data.insert("rndc.key".to_string(), rndc_key_content.as_bytes().to_vec());

        let result = Bind9Manager::parse_rndc_secret_data(&data);

        assert!(result.is_err(), "comment-only rndc.key must not parse");
    }

    // =====================================================================
    // ADR-0023: the key of a `secretRef` source Secret, and its mirror
    // =====================================================================

    use crate::bind9::rndc::{create_rndc_mirror_secret, rndc_key_from_source_secret};
    use crate::crd::{RndcAlgorithm, RndcSecretRef};

    /// A valid base64 key used by the source-Secret tests.
    const SOURCE_KEY: &str = "dGVzdC1rbmRjLWtleS1ieXRlcy10aGlydHktdHdvLWJ5dGVz";

    fn source_ref(value: serde_json::Value) -> RndcSecretRef {
        serde_json::from_value(value).expect("valid RndcSecretRef")
    }

    fn entries(pairs: &[(&str, &str)]) -> BTreeMap<String, Vec<u8>> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.as_bytes().to_vec()))
            .collect()
    }

    fn rndc_key_file(name: &str, algorithm: &str, secret: &str) -> String {
        format!("key \"{name}\" {{\n    algorithm {algorithm};\n    secret \"{secret}\";\n}};\n")
    }

    /// The only key name `named.conf`'s control channel accepts.
    const OPERATOR_KEY_NAME: &str = "bindy-operator";

    #[test]
    fn source_key_comes_from_the_secret_key_entry() {
        let data = entries(&[("my-secret", SOURCE_KEY)]);
        let r = source_ref(serde_json::json!({
            "name": "bindy-corp", "secretKey": "my-secret", "algorithm": "hmac-sha512",
        }));
        let key = rndc_key_from_source_secret(&data, &r).expect("secretKey entry");
        assert_eq!(key.secret, SOURCE_KEY);
        assert_eq!(key.algorithm, RndcAlgorithm::HmacSha512);
    }

    #[test]
    fn the_mirrored_key_is_always_named_bindy_operator() {
        // named.conf's controls block, shared by every instance of a cluster,
        // accepts only that name; the source's own name is not used.
        let data = entries(&[
            ("key-name", "corp-key"),
            ("my-name", "other\"; name"),
            ("secret", SOURCE_KEY),
        ]);
        for r in [
            source_ref(serde_json::json!({"name": "bindy-corp"})),
            source_ref(serde_json::json!({"name": "bindy-corp", "keyNameKey": "my-name"})),
        ] {
            let key = rndc_key_from_source_secret(&data, &r).expect("key");
            assert_eq!(key.name, OPERATOR_KEY_NAME);
        }
    }

    #[test]
    fn the_sources_algorithm_entry_wins_over_the_secret_ref_algorithm() {
        let data = entries(&[("secret", SOURCE_KEY), ("algorithm", "hmac-sha384")]);
        let r = source_ref(serde_json::json!({"name": "bindy-corp"}));
        let key = rndc_key_from_source_secret(&data, &r).expect("default entries");
        assert_eq!(key.algorithm, RndcAlgorithm::HmacSha384);
    }

    #[test]
    fn a_source_with_only_rndc_key_is_parsed_and_renamed() {
        let data = entries(&[(
            "rndc.key",
            &rndc_key_file("file-key", "hmac-sha256", SOURCE_KEY),
        )]);
        let r = source_ref(serde_json::json!({"name": "bindy-corp"}));
        let key = rndc_key_from_source_secret(&data, &r).expect("rndc.key");
        assert_eq!(key.name, OPERATOR_KEY_NAME);
        assert_eq!(key.secret, SOURCE_KEY);
    }

    #[test]
    fn the_secret_key_entry_wins_over_rndc_key() {
        const FILE_KEY: &str = "ZmlsZS1rZXk=";
        let data = entries(&[
            ("my-secret", SOURCE_KEY),
            (
                "rndc.key",
                &rndc_key_file("file-key", "hmac-sha256", FILE_KEY),
            ),
        ]);
        let r = source_ref(serde_json::json!({"name": "bindy-corp", "secretKey": "my-secret"}));
        let key = rndc_key_from_source_secret(&data, &r).expect("secretKey entry");
        assert_eq!(key.secret, SOURCE_KEY);
    }

    #[test]
    fn a_source_with_neither_form_names_the_entries_it_looked_for() {
        let data = entries(&[("key-name", "corp-key")]);
        let r = source_ref(serde_json::json!({"name": "bindy-corp", "secretKey": "my-secret"}));
        let err = rndc_key_from_source_secret(&data, &r)
            .expect_err("a key name alone is not a key")
            .to_string();
        assert!(err.contains("my-secret"), "{err}");
        assert!(err.contains("rndc.key"), "{err}");
    }

    #[test]
    fn a_source_secret_that_is_not_base64_is_refused_without_echoing_it() {
        for bad in ["", "not base64!", "abc\";\n};"] {
            let data = entries(&[("secret", bad)]);
            let r = source_ref(serde_json::json!({"name": "bindy-corp"}));
            let err = rndc_key_from_source_secret(&data, &r)
                .expect_err("invalid key must be refused")
                .to_string();
            if !bad.is_empty() {
                assert!(!err.contains(bad), "error must not echo the key: {err}");
            }
        }
        // Valid base64 is accepted whatever its length.
        let data = entries(&[("secret", "c2VjcmV0")]);
        let r = source_ref(serde_json::json!({"name": "bindy-corp"}));
        assert!(rndc_key_from_source_secret(&data, &r).is_ok());
    }

    #[test]
    fn a_deprecated_source_algorithm_is_refused() {
        let data = entries(&[("secret", SOURCE_KEY), ("algorithm", "hmac-sha1")]);
        let r = source_ref(serde_json::json!({"name": "bindy-corp"}));
        assert!(rndc_key_from_source_secret(&data, &r).is_err());
    }

    #[test]
    fn the_mirror_holds_the_operator_format_and_names_its_source() {
        let key = RndcKeyData {
            name: "corp-key".into(),
            algorithm: RndcAlgorithm::HmacSha256,
            secret: SOURCE_KEY.into(),
        };
        let mirror =
            create_rndc_mirror_secret("dns", "primary-0-rndc-key", &key, "bindy-corp", Some("7"));
        assert_eq!(mirror.metadata.name.as_deref(), Some("primary-0-rndc-key"));
        assert_eq!(mirror.metadata.namespace.as_deref(), Some("dns"));
        let annotations = mirror.metadata.annotations.clone().unwrap_or_default();
        assert_eq!(
            annotations.get(crate::constants::ANNOTATION_RNDC_SOURCE_SECRET),
            Some(&"bindy-corp".to_string())
        );
        assert!(
            !annotations.contains_key(crate::constants::ANNOTATION_RNDC_ROTATE_AT),
            "a mirror is never rotated"
        );
        assert_eq!(
            annotations.get(crate::constants::ANNOTATION_RNDC_SOURCE_VERSION),
            Some(&"7".to_string()),
            "the mirror records the source's resourceVersion (ADR-0024)"
        );
        let data: BTreeMap<String, Vec<u8>> = mirror
            .data
            .clone()
            .unwrap_or_default()
            .into_iter()
            .map(|(k, v)| (k, v.0))
            .collect();
        let keys: Vec<&str> = data.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["algorithm", "key-name", "rndc.key", "secret"]);
        let parsed = Bind9Manager::parse_rndc_secret_data(&data).expect("operator format");
        assert_eq!(parsed.name, "corp-key");
        assert_eq!(parsed.secret, SOURCE_KEY);
    }
}
