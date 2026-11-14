// Copyright (c) 2026 Erick Bourgeois, firestoned
// SPDX-License-Identifier: Apache-2.0

//! Unit tests for `crd_schema.rs`

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use k8s_openapi::apiextensions_apiserver::pkg::apis::apiextensions::v1::{
        CustomResourceDefinition, CustomResourceDefinitionNames, CustomResourceDefinitionSpec,
        CustomResourceDefinitionVersion, CustomResourceValidation, JSONSchemaProps,
        JSONSchemaPropsOrArray, JSONSchemaPropsOrBool,
    };

    use crate::crd_schema::{
        all_crds, is_supported_string_format, strip_unsupported_formats,
        strip_unsupported_schema_formats,
    };

    fn typed(type_: Option<&str>, format: &str) -> JSONSchemaProps {
        JSONSchemaProps {
            type_: type_.map(str::to_string),
            format: Some(format.to_string()),
            ..JSONSchemaProps::default()
        }
    }

    fn kept(type_: Option<&str>, format: &str) -> bool {
        let mut schema = typed(type_, format);
        strip_unsupported_schema_formats(&mut schema);
        schema.format.is_some()
    }

    /// Every `format` left anywhere in `schema`, with the path to it.
    fn formats_in(schema: &serde_json::Value, path: &str, out: &mut Vec<(String, String)>) {
        match schema {
            serde_json::Value::Object(map) => {
                if let (Some(serde_json::Value::String(format)), type_) =
                    (map.get("format"), map.get("type").and_then(|t| t.as_str()))
                {
                    let supported = match type_ {
                        Some("integer") => ["int32", "int64"].contains(&format.as_str()),
                        Some("number") => ["float", "double"].contains(&format.as_str()),
                        None | Some("string") => is_supported_string_format(format),
                        Some(_) => false,
                    };
                    if !supported {
                        out.push((path.to_string(), format.clone()));
                    }
                }
                for (key, child) in map {
                    formats_in(child, &format!("{path}.{key}"), out);
                }
            }
            serde_json::Value::Array(items) => {
                for (i, child) in items.iter().enumerate() {
                    formats_in(child, &format!("{path}[{i}]"), out);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn integer_formats_keep_only_int32_and_int64() {
        assert!(kept(Some("integer"), "int32"));
        assert!(kept(Some("integer"), "int64"));
        for format in ["uint8", "uint16", "uint32", "uint64", "int8", "double"] {
            assert!(
                !kept(Some("integer"), format),
                "{format} kept on an integer"
            );
        }
    }

    #[test]
    fn number_formats_keep_only_float_and_double() {
        assert!(kept(Some("number"), "float"));
        assert!(kept(Some("number"), "double"));
        for format in ["int64", "uint64", "decimal"] {
            assert!(!kept(Some("number"), format), "{format} kept on a number");
        }
    }

    #[test]
    fn string_formats_keep_the_kubernetes_set() {
        for format in [
            "date-time",
            "datetime",
            "byte",
            "ipv4",
            "uuid",
            "k8s-short-name",
        ] {
            assert!(
                kept(Some("string"), format),
                "{format} dropped from a string"
            );
            assert!(
                kept(None, format),
                "{format} dropped from an untyped schema"
            );
        }
        for format in ["uint64", "int32", "json", "ip"] {
            assert!(!kept(Some("string"), format), "{format} kept on a string");
        }
    }

    #[test]
    fn other_types_lose_any_format() {
        for type_ in ["boolean", "object", "array"] {
            assert!(!kept(Some(type_), "int64"), "format kept on {type_}");
            assert!(!kept(Some(type_), "date-time"), "format kept on {type_}");
        }
    }

    #[test]
    fn nested_schemas_are_cleaned_and_a_property_named_format_stays() {
        let mut properties = BTreeMap::new();
        properties.insert("format".to_string(), typed(Some("string"), "uint32"));
        properties.insert(
            "list".to_string(),
            JSONSchemaProps {
                type_: Some("array".to_string()),
                items: Some(JSONSchemaPropsOrArray::Schema(Box::new(typed(
                    Some("integer"),
                    "uint16",
                )))),
                ..JSONSchemaProps::default()
            },
        );
        properties.insert(
            "map".to_string(),
            JSONSchemaProps {
                type_: Some("object".to_string()),
                additional_properties: Some(JSONSchemaPropsOrBool::Schema(Box::new(typed(
                    Some("integer"),
                    "uint64",
                )))),
                ..JSONSchemaProps::default()
            },
        );
        properties.insert(
            "either".to_string(),
            JSONSchemaProps {
                any_of: Some(vec![typed(Some("integer"), "uint8")]),
                ..JSONSchemaProps::default()
            },
        );
        let mut crd = CustomResourceDefinition {
            spec: CustomResourceDefinitionSpec {
                group: "example.com".to_string(),
                names: CustomResourceDefinitionNames::default(),
                scope: "Namespaced".to_string(),
                versions: vec![CustomResourceDefinitionVersion {
                    name: "v1".to_string(),
                    served: true,
                    storage: true,
                    schema: Some(CustomResourceValidation {
                        open_api_v3_schema: Some(JSONSchemaProps {
                            type_: Some("object".to_string()),
                            properties: Some(properties),
                            ..JSONSchemaProps::default()
                        }),
                    }),
                    ..CustomResourceDefinitionVersion::default()
                }],
                ..CustomResourceDefinitionSpec::default()
            },
            ..CustomResourceDefinition::default()
        };

        strip_unsupported_formats(&mut crd);

        let root = crd.spec.versions[0]
            .schema
            .as_ref()
            .and_then(|s| s.open_api_v3_schema.as_ref())
            .expect("schema");
        let props = root.properties.as_ref().expect("properties");
        assert!(props.contains_key("format"), "the property itself stays");
        let json = serde_json::to_value(root).expect("serializes");
        let mut left = Vec::new();
        formats_in(&json, "", &mut left);
        assert!(left.is_empty(), "formats left: {left:?}");
    }

    /// The guard: no CRD bindy ships carries a format the API server drops.
    #[test]
    fn no_shipped_crd_carries_an_unsupported_format() {
        let mut left = Vec::new();
        for crd in all_crds() {
            let name = crd.metadata.name.clone().unwrap_or_default();
            let json = serde_json::to_value(&crd.spec).expect("serializes");
            formats_in(&json, &name, &mut left);
        }
        assert!(left.is_empty(), "unsupported formats: {left:#?}");
    }
}
