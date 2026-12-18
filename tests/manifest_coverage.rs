//! Every operation of the shared manifest (sdks/spec/manifest.json) is generated, under its
//! name, HTTP method and path, and the API version constant matches.

use serde_json::Value;

#[test]
fn every_manifest_operation_is_generated() {
    let manifest: Value = serde_json::from_str(include_str!("../spec/manifest.json")).unwrap();
    assert_eq!(manifest["api_version"].as_str(), Some(rampsend::API_VERSION));
    let ops = manifest["operations"].as_array().unwrap();
    assert_eq!(ops.len(), rampsend::generated::OPERATIONS.len());
    for op in ops {
        let entry = (
            op["name"].as_str().unwrap(),
            op["http_method"].as_str().unwrap(),
            op["path"].as_str().unwrap(),
        );
        assert!(rampsend::generated::OPERATIONS.contains(&entry), "missing {entry:?}");
    }
}

#[test]
fn no_api_keys_resource() {
    // API keys and OAuth grants are not part of the public API (SDK conventions §6.8).
    for (name, _, path) in rampsend::generated::OPERATIONS {
        assert!(!name.starts_with("apiKeys."), "{name}");
        assert!(!path.starts_with("/api-keys"), "{path}");
    }
}
