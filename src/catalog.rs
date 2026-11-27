//! FastWindow v2 store catalog rules.
//!
//! Two responsibilities: validating the shape of a catalog document used by
//! offline `--verify --catalog <local.json>`, and building the catalog entry
//! template handed to `eucli-release publish --entry`. The entry keeps
//! `{{downloadUrl}}`, `{{sha256}}` and `{{sizeBytes}}` placeholders that
//! `eucli-release` substitutes once the GitHub release asset exists.

use serde_json::{json, Map, Value};

use crate::common::CatalogIcon;
use crate::error::{FwReleaseError, Result};
use crate::manifest::ManifestFacts;

const CATALOG_VERSION: u64 = 2;

/// Assert that `catalog` is a FastWindow v2 store catalog document.
pub fn assert_fw_catalog_shape(catalog: &Value) -> Result<()> {
    let object = catalog
        .as_object()
        .ok_or_else(|| FwReleaseError::Catalog("catalog 必须是对象".to_string()))?;
    if object.get("catalogVersion").and_then(Value::as_f64) != Some(CATALOG_VERSION as f64) {
        return Err(FwReleaseError::Catalog(
            "catalog.catalogVersion 必须为 2".to_string(),
        ));
    }
    if !object.get("apps").is_some_and(Value::is_array) {
        return Err(FwReleaseError::Catalog(
            "catalog.apps 必须是数组".to_string(),
        ));
    }
    if !object.get("plugins").is_some_and(Value::is_array) {
        return Err(FwReleaseError::Catalog(
            "catalog.plugins 必须是数组".to_string(),
        ));
    }
    Ok(())
}

/// Build the FastWindow v2 catalog entry template for `eucli-release publish`.
pub fn build_fw_catalog_entry(
    manifest: &ManifestFacts,
    version: &str,
    icon: &CatalogIcon,
) -> Value {
    let mut entry = Map::new();
    entry.insert("type".to_string(), json!(manifest.app_type));
    entry.insert("id".to_string(), json!(manifest.id));
    entry.insert("name".to_string(), json!(manifest.name));
    entry.insert("description".to_string(), json!(manifest.description));
    entry.insert("version".to_string(), json!(version));
    entry.insert("icon".to_string(), json!(icon));
    entry.insert(
        "platforms".to_string(),
        json!({
            "windows": {
                "downloadUrl": "{{downloadUrl}}",
                "sha256": "{{sha256}}",
                "sizeBytes": "{{sizeBytes}}",
            }
        }),
    );
    entry.insert("commands".to_string(), json!(manifest.commands));
    Value::Object(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::parse_manifest_facts;

    fn manifest(app_type: &str) -> ManifestFacts {
        let mut raw = json!({
            "type": app_type,
            "id": "ai-draw",
            "name": "AI Draw",
            "description": "画画",
            "versionSource": "release.json",
            "package": { "windowsExecutable": "ai-draw.exe", "icon": "assets/icon.svg" },
            "commands": [{ "id": "open", "title": "打开" }],
        });
        if app_type == "service-app" {
            raw["service"] = json!({
                "ready": { "type": "log", "match": "ready" },
                "stop": { "type": "terminate" }
            });
        }
        parse_manifest_facts(&raw).unwrap()
    }

    fn icon() -> CatalogIcon {
        CatalogIcon {
            icon_type: "data".to_string(),
            data_url: "data:image/svg+xml;base64,AA==".to_string(),
        }
    }

    #[test]
    fn catalog_shape_accepts_v2_documents() {
        assert!(assert_fw_catalog_shape(&json!({
            "catalogVersion": 2,
            "apps": [],
            "plugins": []
        }))
        .is_ok());
        assert!(assert_fw_catalog_shape(&json!({
            "catalogVersion": 2,
            "generatedAt": "2026-05-01T00:00:00.000Z",
            "host": { "id": "fast-window" },
            "apps": [{ "id": "ai-draw" }],
            "plugins": [{ "id": "p" }]
        }))
        .is_ok());
    }

    #[test]
    fn catalog_shape_rejects_malformed_documents() {
        assert!(assert_fw_catalog_shape(&json!(null))
            .unwrap_err()
            .to_string()
            .contains("catalog 必须是对象"));
        assert!(assert_fw_catalog_shape(&json!([]))
            .unwrap_err()
            .to_string()
            .contains("catalog 必须是对象"));
        assert!(assert_fw_catalog_shape(&json!({
            "catalogVersion": 1, "apps": [], "plugins": []
        }))
        .unwrap_err()
        .to_string()
        .contains("catalogVersion 必须为 2"));
        assert!(assert_fw_catalog_shape(&json!({
            "catalogVersion": 2, "apps": {}, "plugins": []
        }))
        .unwrap_err()
        .to_string()
        .contains("apps 必须是数组"));
        assert!(assert_fw_catalog_shape(&json!({
            "catalogVersion": 2, "apps": []
        }))
        .unwrap_err()
        .to_string()
        .contains("plugins 必须是数组"));
    }

    #[test]
    fn desktop_entry_matches_store_schema() {
        let entry = build_fw_catalog_entry(&manifest("desktop-app"), "0.1.9", &icon());
        assert_eq!(
            entry,
            json!({
                "type": "desktop-app",
                "id": "ai-draw",
                "name": "AI Draw",
                "description": "画画",
                "version": "0.1.9",
                "icon": { "type": "data", "dataUrl": "data:image/svg+xml;base64,AA==" },
                "platforms": {
                    "windows": {
                        "downloadUrl": "{{downloadUrl}}",
                        "sha256": "{{sha256}}",
                        "sizeBytes": "{{sizeBytes}}"
                    }
                },
                "commands": [{ "id": "open", "title": "打开" }]
            })
        );
    }

    #[test]
    fn service_entry_keeps_its_type_and_empty_commands() {
        let mut facts = manifest("service-app");
        facts.commands.clear();
        let entry = build_fw_catalog_entry(&facts, "2.0.0", &icon());
        assert_eq!(entry["type"], json!("service-app"));
        assert_eq!(entry["version"], json!("2.0.0"));
        assert_eq!(entry["commands"], json!([]));
        assert_eq!(
            entry["platforms"]["windows"]["sizeBytes"],
            json!("{{sizeBytes}}")
        );
    }
}
