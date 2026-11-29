//! Offline store package verification.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Serialize;
use serde_json::{json, Value};

use crate::catalog;
use crate::common::{
    artifact_facts, normalize_relative_path, read_version, store_icon_package_path, ArtifactFacts,
};
use crate::error::{FwReleaseError, Result};
use crate::manifest::{self, ManifestFacts};
use crate::packager::unpack_zip_safe;

/// Reserved store package directory that applications must not ship by default.
const RESERVED_DATA_DIR_NAME: &str = "data";

/// One verification check (and its detail when the check carries one).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VerifyCheck {
    /// Check name, e.g. `packaged-manifest`.
    pub name: String,
    /// Whether the check passed.
    pub ok: bool,
    /// Optional detail such as the icon path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Result of comparing a package against a local store catalog entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CatalogCheckResult {
    /// Application id from the catalog entry.
    pub id: String,
    /// Version from the catalog entry.
    pub version: String,
    /// Lower-case catalog SHA-256.
    pub sha256: String,
    /// Catalog download URL.
    #[serde(rename = "downloadUrl")]
    pub download_url: String,
}

/// Summary of an offline store package verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VerifyResult {
    /// Verified application id.
    #[serde(rename = "appId")]
    pub app_id: String,
    /// Verified application version.
    pub version: String,
    /// Artifact facts of the verified package.
    pub artifact: ArtifactFacts,
    /// Ordered check results.
    pub checks: Vec<VerifyCheck>,
    /// Catalog comparison result when `--catalog` was supplied.
    pub catalog: Option<CatalogCheckResult>,
}

/// Locate the most recently modified artifact directly inside `out_dir`.
///
/// Hidden files and directories are ignored; only regular files are
/// considered, the most recently modified file wins and equal modification
/// times tie-break on the file name ascending.
pub fn latest_artifact_in_dir(out_dir: &Path) -> Result<PathBuf> {
    let unreadable = || out_dir_unreadable_error(out_dir);
    let entries = fs::read_dir(out_dir).map_err(|_| unreadable())?;
    let mut files: Vec<(SystemTime, String, PathBuf)> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| unreadable())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let file_type = entry.file_type().map_err(|_| unreadable())?;
        if !file_type.is_file() {
            continue;
        }
        let metadata = entry.metadata().map_err(|_| unreadable())?;
        let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        files.push((modified, name, entry.path()));
    }
    files.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
    files
        .into_iter()
        .next()
        .map(|(_, _, path)| path)
        .ok_or_else(|| {
            FwReleaseError::Verification(format!(
                "商店包产出目录没有成品文件：{}（可用 --zip 指定成品）",
                out_dir.display()
            ))
        })
}

fn out_dir_unreadable_error(out_dir: &Path) -> FwReleaseError {
    FwReleaseError::Verification(format!(
        "商店包产出目录不可读：{}（可用 --zip 指定成品）",
        out_dir.display()
    ))
}

/// Verify a store package offline against its source manifest.
///
/// Checks run in order and the first failure aborts verification, matching the
/// reference protocol tool: `packaged-manifest`, `icon`, `windows-executable`,
/// `no-reserved-data-dir` and the optional local `catalog-entry` comparison.
pub fn verify_store_package(
    app_dir: &Path,
    zip_path: &Path,
    catalog_path: Option<&Path>,
) -> Result<VerifyResult> {
    let protocol_dir = manifest::locate_protocol_dir(app_dir)?;
    let facts = manifest::load_manifest_facts(&protocol_dir)?;
    let version = read_version(app_dir, &facts.version_source)?;

    // `artifact_facts` rejects empty paths, missing files and empty files.
    let artifact = artifact_facts(zip_path)?;

    let temp_dir =
        tempfile::tempdir().map_err(|error| FwReleaseError::io("创建临时目录失败", error))?;
    unpack_zip_safe(&artifact.path, temp_dir.path())?;

    let mut checks: Vec<VerifyCheck> = Vec::new();

    let packaged = read_packaged_manifest(temp_dir.path())?;
    compare_packaged_manifest(&packaged, &facts, &version)?;
    checks.push(VerifyCheck {
        name: "packaged-manifest".to_string(),
        ok: true,
        detail: None,
    });

    let icon_relative = packaged_icon_relative(&packaged)?;
    if !is_non_empty_file(&temp_dir.path().join(&icon_relative)) {
        return Err(FwReleaseError::Verification(format!(
            "商店包缺少图标或图标为空文件：{icon_relative}"
        )));
    }
    checks.push(VerifyCheck {
        name: "icon".to_string(),
        ok: true,
        detail: Some(icon_relative),
    });

    if !temp_dir.path().join(&facts.executable).exists() {
        return Err(FwReleaseError::Verification(format!(
            "商店包缺少入口程序：{}",
            facts.executable
        )));
    }
    checks.push(VerifyCheck {
        name: "windows-executable".to_string(),
        ok: true,
        detail: Some(facts.executable.clone()),
    });

    let reserved_data_dir = temp_dir.path().join(RESERVED_DATA_DIR_NAME);
    if reserved_data_dir.exists()
        && !manifest::is_reserved_name_exempted(
            &facts.reserved_name_exemptions,
            RESERVED_DATA_DIR_NAME,
        )
    {
        return Err(FwReleaseError::Verification(format!(
            "商店包不允许包含保留数据目录：{RESERVED_DATA_DIR_NAME}"
        )));
    }
    checks.push(VerifyCheck {
        name: "no-reserved-data-dir".to_string(),
        ok: true,
        detail: None,
    });

    let catalog_result = match catalog_path {
        Some(path) if !path.to_string_lossy().trim().is_empty() => {
            let result = compare_catalog_entry(path, &facts, &version, &artifact.sha256)?;
            checks.push(VerifyCheck {
                name: "catalog-entry".to_string(),
                ok: true,
                detail: Some(result.id.clone()),
            });
            Some(result)
        }
        _ => None,
    };

    Ok(VerifyResult {
        app_id: facts.id,
        version,
        artifact,
        checks,
        catalog: catalog_result,
    })
}

fn read_packaged_manifest(package_root: &Path) -> Result<Value> {
    let manifest_path = package_root.join(manifest::MANIFEST_FILE_NAME);
    if !manifest_path.exists() {
        return Err(FwReleaseError::Verification(format!(
            "商店包缺少 {}",
            manifest::MANIFEST_FILE_NAME
        )));
    }
    let text = fs::read_to_string(&manifest_path).map_err(|error| {
        FwReleaseError::Verification(format!("解析商店包内 fw-app.json 失败：{error}"))
    })?;
    serde_json::from_str(&text).map_err(|error| {
        FwReleaseError::Verification(format!("解析商店包内 fw-app.json 失败：{error}"))
    })
}

fn compare_packaged_manifest(packaged: &Value, facts: &ManifestFacts, version: &str) -> Result<()> {
    assert_same_json(
        &field_value(packaged, &["type"]),
        &Value::String(facts.app_type.clone()),
        "清单 type",
    )?;
    assert_same_json(
        &field_value(packaged, &["id"]),
        &Value::String(facts.id.clone()),
        "清单 id",
    )?;
    assert_same_json(
        &field_value(packaged, &["name"]),
        &Value::String(facts.name.clone()),
        "清单 name",
    )?;
    assert_same_json(
        &field_value(packaged, &["description"]),
        &Value::String(facts.description.clone()),
        "清单 description",
    )?;
    let expected_commands = serde_json::to_value(&facts.commands).map_err(|error| {
        FwReleaseError::Verification(format!("序列化清单 commands 失败：{error}"))
    })?;
    assert_same_json(
        &normalized_packaged_commands(packaged),
        &expected_commands,
        "清单 commands",
    )?;
    assert_same_service(packaged.get("service").cloned(), &facts.service)?;
    assert_same_json(
        &field_value(packaged, &["package", "windowsExecutable"]),
        &Value::String(facts.executable.clone()),
        "清单 windowsExecutable",
    )?;
    assert_same_json(
        &field_value(packaged, &["package", "icon"]),
        &Value::String(store_icon_package_path(&facts.icon)),
        "清单 icon",
    )?;
    assert_same_json(
        &Value::String(scalar_trimmed(packaged.get("version"))),
        &Value::String(version.to_string()),
        "包内版本",
    )?;
    Ok(())
}

fn assert_same_json(actual: &Value, expected: &Value, label: &str) -> Result<()> {
    if actual != expected {
        return Err(FwReleaseError::Verification(format!(
            "{label} 与源清单不一致：包内={}，源={}",
            compact_json(actual),
            compact_json(expected)
        )));
    }
    Ok(())
}

/// Compare the packaged `service` declaration strictly, distinguishing an
/// absent field from an explicit JSON `null` exactly like the reference tool.
fn assert_same_service(actual: Option<Value>, expected: &Option<Value>) -> Result<()> {
    if actual != *expected {
        return Err(FwReleaseError::Verification(format!(
            "清单 service 与源清单不一致：包内={}，源={}",
            optional_json(&actual),
            optional_json(expected)
        )));
    }
    Ok(())
}

/// Normalize packaged shortcut commands: absent / `null` mean an empty list and
/// both sides compare trimmed `id` / `title` text.
fn normalized_packaged_commands(packaged: &Value) -> Value {
    match packaged.get("commands") {
        None | Some(Value::Null) => json!([]),
        Some(Value::Array(items)) => Value::Array(
            items
                .iter()
                .map(|item| {
                    json!({
                        "id": scalar_trimmed(item.get("id")),
                        "title": scalar_trimmed(item.get("title")),
                    })
                })
                .collect(),
        ),
        Some(other) => other.clone(),
    }
}

fn packaged_icon_relative(packaged: &Value) -> Result<String> {
    normalize_relative_path(
        &scalar_trimmed(field_ref(packaged, &["package", "icon"])),
        "package.icon",
    )
}

fn compare_catalog_entry(
    catalog_path: &Path,
    facts: &ManifestFacts,
    version: &str,
    artifact_sha256: &str,
) -> Result<CatalogCheckResult> {
    let text = fs::read_to_string(catalog_path)
        .map_err(|error| FwReleaseError::Verification(format!("读取本地商店目录失败：{error}")))?;
    let document: Value = serde_json::from_str(&text)
        .map_err(|error| FwReleaseError::Verification(format!("读取本地商店目录失败：{error}")))?;
    catalog::assert_fw_catalog_shape(&document)?;
    let apps = document
        .get("apps")
        .and_then(Value::as_array)
        .ok_or_else(|| FwReleaseError::Catalog("catalog.apps 必须是数组".to_string()))?;
    let entry = apps
        .iter()
        .find(|app| scalar_trimmed(app.get("id")) == facts.id)
        .ok_or_else(|| {
            FwReleaseError::Verification(format!("本地商店目录中没有该应用条目：{}", facts.id))
        })?;

    let entry_version = scalar_trimmed(entry.get("version"));
    assert_same_json(
        &Value::String(entry_version.clone()),
        &Value::String(version.to_string()),
        "目录条目版本",
    )?;

    let windows = entry
        .get("platforms")
        .and_then(|value| value.get("windows"));
    let entry_sha256 = scalar_trimmed(windows.and_then(|value| value.get("sha256"))).to_lowercase();
    assert_same_json(
        &Value::String(entry_sha256.clone()),
        &Value::String(artifact_sha256.to_string()),
        "目录条目 sha256",
    )?;

    Ok(CatalogCheckResult {
        id: facts.id.clone(),
        version: entry_version,
        sha256: entry_sha256,
        download_url: scalar_trimmed(windows.and_then(|value| value.get("downloadUrl"))),
    })
}

fn field_ref<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut current = value;
    for key in path {
        current = current.get(*key)?;
    }
    Some(current)
}

fn field_value(value: &Value, path: &[&str]) -> Value {
    field_ref(value, path).cloned().unwrap_or(Value::Null)
}

fn is_non_empty_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
}

fn scalar_trimmed(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string().trim().to_string(),
    }
}

fn compact_json(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

fn optional_json(value: &Option<Value>) -> String {
    match value {
        Some(value) => compact_json(value),
        None => "undefined".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use serde_json::json;

    use crate::common::sha256_file_hex;
    use crate::packager::pack_zip_dir;

    fn write_json(path: &Path, value: &Value) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(
            path,
            format!("{}\n", serde_json::to_string_pretty(value).unwrap()),
        )
        .unwrap();
    }

    fn merge_shallow(base: &mut Value, patch: Value) {
        let base_object = base.as_object_mut().unwrap();
        for (key, value) in patch.as_object().unwrap() {
            base_object.insert(key.clone(), value.clone());
        }
    }

    fn base_source_manifest() -> Value {
        json!({
            "type": "desktop-app",
            "id": "sample-app",
            "name": "Sample App",
            "description": "样例应用",
            "versionSource": "release.json",
            "package": { "windowsExecutable": "sample-app.exe", "icon": "assets/icon.svg" },
            "commands": [{ "id": "open", "title": "打开" }],
        })
    }

    #[derive(Default)]
    struct FixtureOptions {
        source_icon_path: Option<String>,
        source_icon: Option<String>,
        source_commands: Option<Value>,
        source_exemptions: Option<Value>,
        packaged_overrides: Option<Value>,
        omit_packaged_commands: bool,
        omit_exe: bool,
        omit_icon: bool,
        include_data_dir: bool,
        zip_name: Option<String>,
    }

    struct VerifyFixture {
        _root_dir: tempfile::TempDir,
        root: PathBuf,
        protocol_dir: PathBuf,
        out_dir: PathBuf,
        zip_path: PathBuf,
    }

    fn create_verify_fixture(options: FixtureOptions) -> VerifyFixture {
        let root_dir = tempfile::tempdir().unwrap();
        let root = root_dir.path().join("app");
        fs::create_dir_all(&root).unwrap();
        let protocol_dir = root.join(".fast-window-dev-protocol");
        fs::create_dir_all(&protocol_dir).unwrap();
        fs::write(root.join("release.json"), r#"{ "version": "1.2.3" }"#).unwrap();

        let source_icon_path = options
            .source_icon_path
            .unwrap_or_else(|| "assets/icon.svg".to_string());
        let source_icon_file = root.join(&source_icon_path);
        fs::create_dir_all(source_icon_file.parent().unwrap()).unwrap();
        fs::write(
            &source_icon_file,
            "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>",
        )
        .unwrap();

        let mut manifest = base_source_manifest();
        manifest["package"]["icon"] = json!(options
            .source_icon
            .unwrap_or_else(|| "assets/icon.svg".to_string()));
        if let Some(commands) = options.source_commands {
            manifest["commands"] = commands;
        }
        if let Some(exemptions) = options.source_exemptions {
            manifest["reservedNameExemptions"] = exemptions;
        }
        write_json(&protocol_dir.join("fw-app.json"), &manifest);

        let package_dir = root.join("package-src");
        fs::create_dir_all(package_dir.join("assets")).unwrap();
        if !options.omit_exe {
            fs::write(package_dir.join("sample-app.exe"), "fake-exe").unwrap();
        }
        if !options.omit_icon {
            fs::write(
                package_dir.join("assets/icon.svg"),
                "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>",
            )
            .unwrap();
        }
        if options.include_data_dir {
            fs::create_dir_all(package_dir.join("data")).unwrap();
            fs::write(package_dir.join("data/icudtl.dat"), "x").unwrap();
        }

        let mut packaged = json!({
            "type": manifest["type"].clone(),
            "id": manifest["id"].clone(),
            "name": manifest["name"].clone(),
            "description": manifest["description"].clone(),
            "version": "1.2.3",
            "package": manifest["package"].clone(),
        });
        if let Some(commands) = manifest.get("commands") {
            packaged["commands"] = commands.clone();
        }
        if let Some(overrides) = options.packaged_overrides {
            merge_shallow(&mut packaged, overrides);
        }
        if options.omit_packaged_commands {
            packaged.as_object_mut().unwrap().remove("commands");
        }
        write_json(&package_dir.join("fw-app.json"), &packaged);

        // The store output directory is external to the application source tree.
        let out_dir = root_dir.path().join("store-out");
        fs::create_dir_all(&out_dir).unwrap();
        let zip_path = out_dir.join(
            options
                .zip_name
                .unwrap_or_else(|| "sample-app-1.2.3-windows.zip".to_string()),
        );
        pack_zip_dir(&package_dir, &zip_path).unwrap();

        VerifyFixture {
            _root_dir: root_dir,
            root,
            protocol_dir,
            out_dir,
            zip_path,
        }
    }

    fn set_modified(path: &Path, time: SystemTime) {
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(time).unwrap();
    }

    fn check_names(result: &VerifyResult) -> Vec<&str> {
        result
            .checks
            .iter()
            .map(|check| check.name.as_str())
            .collect()
    }

    #[test]
    fn complete_package_verifies_and_reports_summary() {
        let fixture = create_verify_fixture(FixtureOptions::default());
        let result = verify_store_package(&fixture.root, &fixture.zip_path, None).unwrap();

        assert_eq!(result.app_id, "sample-app");
        assert_eq!(result.version, "1.2.3");
        let sha = &result.artifact.sha256;
        assert_eq!(sha.len(), 64, "{sha}");
        assert!(sha.chars().all(|character| character.is_ascii_hexdigit()));
        assert_eq!(sha, &sha.to_lowercase());
        assert_eq!(
            check_names(&result),
            vec![
                "packaged-manifest",
                "icon",
                "windows-executable",
                "no-reserved-data-dir",
            ]
        );
        assert!(result.checks.iter().all(|check| check.ok));
        assert_eq!(result.catalog, None);
        assert!(!fixture.protocol_dir.join("dist").exists());
    }

    #[test]
    fn packaged_commands_missing_equals_empty_list() {
        let fixture = create_verify_fixture(FixtureOptions {
            source_commands: Some(json!([])),
            omit_packaged_commands: true,
            ..FixtureOptions::default()
        });
        let result = verify_store_package(&fixture.root, &fixture.zip_path, None).unwrap();
        assert_eq!(result.app_id, "sample-app");
    }

    #[test]
    fn latest_artifact_is_located_without_name_guessing() {
        let fixture = create_verify_fixture(FixtureOptions {
            zip_name: Some("sample-app_1.2.3_windows-x64.zip".to_string()),
            ..FixtureOptions::default()
        });
        let latest = latest_artifact_in_dir(&fixture.out_dir).unwrap();
        assert_eq!(
            latest.file_name().unwrap(),
            "sample-app_1.2.3_windows-x64.zip"
        );

        let result = verify_store_package(&fixture.root, &latest, None).unwrap();
        assert_eq!(
            result.artifact.file_name,
            "sample-app_1.2.3_windows-x64.zip"
        );
    }

    #[test]
    fn latest_artifact_prefers_most_recent_modification() {
        let fixture = create_verify_fixture(FixtureOptions::default());
        let stale_zip = fixture.out_dir.join("sample-app-0.9.9-windows.zip");
        fs::copy(&fixture.zip_path, &stale_zip).unwrap();
        let past = SystemTime::now()
            .checked_sub(Duration::from_secs(60))
            .unwrap();
        set_modified(&stale_zip, past);

        let latest = latest_artifact_in_dir(&fixture.out_dir).unwrap();
        assert_eq!(latest.file_name().unwrap(), "sample-app-1.2.3-windows.zip");

        let result = verify_store_package(&fixture.root, &latest, None).unwrap();
        assert_eq!(result.artifact.file_name, "sample-app-1.2.3-windows.zip");
    }

    #[test]
    fn verifies_explicit_artifact_and_reports_missing() {
        let fixture = create_verify_fixture(FixtureOptions {
            zip_name: Some("sample-app_1.2.3_windows-x64.zip".to_string()),
            ..FixtureOptions::default()
        });
        let result = verify_store_package(&fixture.root, &fixture.zip_path, None).unwrap();
        assert_eq!(
            result.artifact.file_name,
            "sample-app_1.2.3_windows-x64.zip"
        );

        let missing = fixture.root.join("missing.zip");
        let error = verify_store_package(&fixture.root, &missing, None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("成品文件不存在"), "{error}");
    }

    #[test]
    fn rejects_packaged_service_mismatch() {
        let fixture = create_verify_fixture(FixtureOptions {
            packaged_overrides: Some(json!({
                "service": {
                    "ready": { "type": "log", "match": "is ready" },
                    "stop": { "type": "terminate" },
                },
            })),
            ..FixtureOptions::default()
        });
        let error = verify_store_package(&fixture.root, &fixture.zip_path, None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("清单 service 与源清单不一致"), "{error}");
    }

    #[test]
    fn icon_detail_uses_package_basename() {
        let fixture = create_verify_fixture(FixtureOptions {
            source_icon_path: Some(".fast-window-dev-protocol/assets/icon.svg".to_string()),
            source_icon: Some(".fast-window-dev-protocol/assets/icon.svg".to_string()),
            packaged_overrides: Some(json!({
                "package": { "windowsExecutable": "sample-app.exe", "icon": "assets/icon.svg" },
            })),
            ..FixtureOptions::default()
        });
        let result = verify_store_package(&fixture.root, &fixture.zip_path, None).unwrap();
        let icon_check = result
            .checks
            .iter()
            .find(|check| check.name == "icon")
            .unwrap();
        assert_eq!(icon_check.detail.as_deref(), Some("assets/icon.svg"));
    }

    #[test]
    fn rejects_icon_path_not_rewritten_to_package_base() {
        let fixture = create_verify_fixture(FixtureOptions {
            source_icon_path: Some(".fast-window-dev-protocol/assets/icon.svg".to_string()),
            source_icon: Some(".fast-window-dev-protocol/assets/icon.svg".to_string()),
            packaged_overrides: Some(json!({
                "package": {
                    "windowsExecutable": "sample-app.exe",
                    "icon": ".fast-window-dev-protocol/assets/icon.svg",
                },
            })),
            ..FixtureOptions::default()
        });
        let error = verify_store_package(&fixture.root, &fixture.zip_path, None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("清单 icon 与源清单不一致"), "{error}");
    }

    #[test]
    fn rejects_tampered_packaged_manifest() {
        let fixture = create_verify_fixture(FixtureOptions {
            packaged_overrides: Some(json!({ "name": "Other App" })),
            ..FixtureOptions::default()
        });
        let error = verify_store_package(&fixture.root, &fixture.zip_path, None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("清单 name 与源清单不一致"), "{error}");
    }

    #[test]
    fn rejects_version_mismatch() {
        let fixture = create_verify_fixture(FixtureOptions {
            packaged_overrides: Some(json!({ "version": "9.9.9" })),
            ..FixtureOptions::default()
        });
        let error = verify_store_package(&fixture.root, &fixture.zip_path, None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("包内版本"), "{error}");
    }

    #[test]
    fn rejects_package_without_icon() {
        let fixture = create_verify_fixture(FixtureOptions {
            omit_icon: true,
            ..FixtureOptions::default()
        });
        let error = verify_store_package(&fixture.root, &fixture.zip_path, None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("缺少图标"), "{error}");
    }

    #[test]
    fn rejects_package_without_executable() {
        let fixture = create_verify_fixture(FixtureOptions {
            omit_exe: true,
            ..FixtureOptions::default()
        });
        let error = verify_store_package(&fixture.root, &fixture.zip_path, None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("缺少入口程序"), "{error}");
    }

    #[test]
    fn exemption_allows_named_reserved_data_dir() {
        let blocked = create_verify_fixture(FixtureOptions {
            include_data_dir: true,
            ..FixtureOptions::default()
        });
        let error = verify_store_package(&blocked.root, &blocked.zip_path, None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("不允许包含保留数据目录"), "{error}");

        let allowed = create_verify_fixture(FixtureOptions {
            include_data_dir: true,
            source_exemptions: Some(json!([
                { "name": "data", "reason": "Flutter 运行资源目录" }
            ])),
            ..FixtureOptions::default()
        });
        let result = verify_store_package(&allowed.root, &allowed.zip_path, None).unwrap();
        assert!(result
            .checks
            .iter()
            .any(|check| check.name == "no-reserved-data-dir" && check.ok));
    }

    #[test]
    fn local_catalog_entry_is_compared() {
        let fixture = create_verify_fixture(FixtureOptions::default());
        let sha256 = sha256_file_hex(&fixture.zip_path).unwrap();
        let catalog_path = fixture.root.join("catalog.json");
        write_json(
            &catalog_path,
            &json!({
                "catalogVersion": 2,
                "apps": [{
                    "id": "sample-app",
                    "name": "Sample App",
                    "version": "1.2.3",
                    "platforms": {
                        "windows": {
                            "downloadUrl": "https://example.com/sample-app-1.2.3-windows.zip",
                            "sha256": sha256,
                        },
                    },
                }],
                "plugins": [],
            }),
        );

        let result =
            verify_store_package(&fixture.root, &fixture.zip_path, Some(&catalog_path)).unwrap();
        let catalog = result.catalog.as_ref().unwrap();
        assert_eq!(catalog.id, "sample-app");
        assert_eq!(catalog.version, "1.2.3");
        assert_eq!(catalog.sha256, sha256);
        assert_eq!(
            catalog.download_url,
            "https://example.com/sample-app-1.2.3-windows.zip"
        );
        assert!(result
            .checks
            .iter()
            .any(|check| check.name == "catalog-entry" && check.ok));

        write_json(
            &catalog_path,
            &json!({
                "catalogVersion": 2,
                "apps": [{
                    "id": "sample-app",
                    "name": "Sample App",
                    "version": "1.2.3",
                    "platforms": {
                        "windows": {
                            "downloadUrl": "https://example.com/sample-app-1.2.3-windows.zip",
                            "sha256": "f".repeat(64),
                        },
                    },
                }],
                "plugins": [],
            }),
        );
        let error = verify_store_package(&fixture.root, &fixture.zip_path, Some(&catalog_path))
            .unwrap_err()
            .to_string();
        assert!(error.contains("目录条目 sha256"), "{error}");
    }

    #[test]
    fn catalog_comparison_rejects_version_and_missing_entry() {
        let fixture = create_verify_fixture(FixtureOptions::default());
        let sha256 = sha256_file_hex(&fixture.zip_path).unwrap();
        let catalog_path = fixture.root.join("catalog.json");

        write_json(
            &catalog_path,
            &json!({
                "catalogVersion": 2,
                "apps": [{
                    "id": "sample-app",
                    "version": "0.9.9",
                    "platforms": { "windows": { "sha256": sha256 } },
                }],
                "plugins": [],
            }),
        );
        let error = verify_store_package(&fixture.root, &fixture.zip_path, Some(&catalog_path))
            .unwrap_err()
            .to_string();
        assert!(error.contains("目录条目版本"), "{error}");

        write_json(
            &catalog_path,
            &json!({
                "catalogVersion": 2,
                "apps": [{ "id": "other-app", "version": "1.2.3" }],
                "plugins": [],
            }),
        );
        let error = verify_store_package(&fixture.root, &fixture.zip_path, Some(&catalog_path))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("本地商店目录中没有该应用条目：sample-app"),
            "{error}"
        );
    }

    #[test]
    fn latest_artifact_ignores_hidden_files_and_directories() {
        let dir = tempfile::tempdir().unwrap();
        let out_dir = dir.path();
        fs::create_dir_all(out_dir.join("nested")).unwrap();
        fs::write(out_dir.join("b.zip"), "b").unwrap();
        fs::write(out_dir.join("a.zip"), "a").unwrap();
        fs::write(out_dir.join(".hidden.zip"), "hidden").unwrap();

        let now = SystemTime::now();
        let older = now.checked_sub(Duration::from_secs(60)).unwrap();
        set_modified(&out_dir.join("a.zip"), older);
        set_modified(&out_dir.join("b.zip"), older);
        set_modified(&out_dir.join(".hidden.zip"), now);

        let latest = latest_artifact_in_dir(out_dir).unwrap();
        assert_eq!(latest.file_name().unwrap(), "a.zip");

        let empty_dir = tempfile::tempdir().unwrap();
        let error = latest_artifact_in_dir(empty_dir.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("商店包产出目录没有成品文件"), "{error}");

        let missing_dir = tempfile::tempdir().unwrap();
        let error = latest_artifact_in_dir(&missing_dir.path().join("absent"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("商店包产出目录不可读"), "{error}");
    }
}
