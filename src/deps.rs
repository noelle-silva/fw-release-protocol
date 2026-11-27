//! Tauri frontend/Rust crate dependency parity inspection.
//!
//! Every `@tauri-apps/*` package declared by an application must share a minor
//! version with its corresponding crate in `src-tauri/Cargo.lock`. The module
//! only inspects: how ranges get narrowed and when dependencies are reinstalled
//! stays the application's decision.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{FwReleaseError, Result};

const NPM_SCOPE: &str = "@tauri-apps/";
const CARGO_LOCK_RELATIVE_PATH: &str = "src-tauri/Cargo.lock";

/// Per-package parity verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DepEntryStatus {
    /// Declared range and installed minor version both agree with the crate.
    Ok,
    /// Versions agree, but the declared range may drift to another minor.
    Loose,
    /// The installed package sits on a different minor than the crate.
    Drift,
    /// `Cargo.lock` has no crate for the declared package.
    Unbound,
}

/// One `@tauri-apps/*` package compared against its crate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DepEntry {
    /// npm package name, e.g. `@tauri-apps/api`.
    pub package_name: String,
    /// Rust crate name, e.g. `tauri`.
    pub crate_name: String,
    /// Crate version from `Cargo.lock`, empty when unbound.
    pub crate_version: String,
    /// Range declared in `package.json`.
    pub declared_range: String,
    /// Version actually installed under `node_modules`, empty when absent.
    pub installed_version: String,
    /// Parity verdict.
    pub status: DepEntryStatus,
    /// Suggested `~major.minor.0` range when a crate version is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggested_range: Option<String>,
}

/// Per-application parity verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppDepStatus {
    /// Every entry agrees.
    Ok,
    /// Every entry agrees but at least one range is loose.
    Loose,
    /// At least one entry drifts.
    Failing,
    /// The application does not depend on Tauri frontend packages.
    Skipped,
    /// The application directory could not be inspected.
    Unavailable,
}

/// Summary report for one application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppDepReport {
    /// Registered application name.
    pub app_name: String,
    /// Application directory.
    pub app_dir: String,
    /// Aggregate verdict.
    pub status: AppDepStatus,
    /// Human-readable explanation for skipped/unavailable apps.
    pub detail: String,
    /// Per-package entries; empty for skipped/unavailable apps.
    pub entries: Vec<DepEntry>,
}

/// Result of inspecting one application directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepInspection {
    /// Whether the application is a Node project depending on Tauri packages.
    pub applicable: bool,
    /// Per-package comparison entries.
    pub entries: Vec<DepEntry>,
}

/// An application to inspect when producing aggregate reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppDepCandidate {
    /// Registered application name.
    pub app_name: String,
    /// Application directory.
    pub app_dir: PathBuf,
    /// Reason the directory is unavailable, if it is.
    pub unavailable_reason: Option<String>,
}

/// Map an npm package to its Tauri crate name.
///
/// `@tauri-apps/api` and the `@tauri-apps/cli` build tool track the core
/// `tauri` crate; plugin packages map to `tauri-plugin-<suffix>`.
pub fn crate_name_for_npm_package(package_name: &str) -> String {
    let suffix = package_name.get(NPM_SCOPE.len()..).unwrap_or(package_name);
    if suffix == "api" || suffix == "cli" {
        "tauri".to_string()
    } else {
        format!("tauri-{suffix}")
    }
}

/// Extract the `major.minor` prefix of a version string.
pub fn minor_of(version: &str) -> String {
    let segments: Vec<&str> = version.split('.').collect();
    if segments.len() >= 2 {
        format!("{}.{}", segments[0], segments[1])
    } else {
        String::new()
    }
}

/// Whether a declared range can cross into another minor version.
///
/// `~` ranges and exact versions cannot; caret and wildcard ranges can.
pub fn range_crosses_minor(range: &str) -> bool {
    let text = range.trim();
    if text.starts_with('~') {
        return false;
    }
    let segments: Vec<&str> = text.split('.').collect();
    let exact = segments.len() == 3
        && segments
            .iter()
            .all(|segment| !segment.is_empty() && segment.chars().all(|c| c.is_ascii_digit()));
    !exact
}

/// Read `name -> version` pairs from a `Cargo.lock` file.
///
/// `Cargo.lock` stacks `[[package]]` blocks and a crate may appear with several
/// versions; the first occurrence wins because an application's direct
/// dependency is always the outermost declared one.
pub fn read_crate_versions(cargo_lock_file: &Path) -> Result<HashMap<String, String>> {
    let content = fs::read_to_string(cargo_lock_file).map_err(|error| {
        FwReleaseError::io(
            format!("读取 Cargo.lock 失败：{}", cargo_lock_file.display()),
            error,
        )
    })?;
    let mut versions = HashMap::new();
    for block in content.split("[[package]]") {
        let name = quoted_field(block, "name");
        let version = quoted_field(block, "version");
        if let (Some(name), Some(version)) = (name, version) {
            versions.entry(name).or_insert(version);
        }
    }
    Ok(versions)
}

/// Inspect one application directory for Tauri dependency parity.
pub fn inspect_app_deps(app_dir: &Path) -> Result<DepInspection> {
    let package_file = app_dir.join("package.json");
    let cargo_lock_file = app_dir.join(CARGO_LOCK_RELATIVE_PATH);
    if !package_file.is_file() || !cargo_lock_file.is_file() {
        return Ok(DepInspection {
            applicable: false,
            entries: Vec::new(),
        });
    }

    let manifest = read_json_file(&package_file, "package.json")?;
    let declared = declared_dependencies(&manifest);
    let mut packages: Vec<String> = declared
        .keys()
        .filter(|name| name.starts_with(NPM_SCOPE))
        .cloned()
        .collect();
    if packages.is_empty() {
        return Ok(DepInspection {
            applicable: false,
            entries: Vec::new(),
        });
    }
    packages.sort();

    let crates = read_crate_versions(&cargo_lock_file)?;
    let mut entries = Vec::with_capacity(packages.len());
    for package_name in packages {
        let crate_name = crate_name_for_npm_package(&package_name);
        let crate_version = crates.get(&crate_name).cloned().unwrap_or_default();
        let declared_range = declared
            .get(&package_name)
            .map(value_text)
            .unwrap_or_default();
        let installed_version = read_installed_version(app_dir, &package_name);
        if crate_version.is_empty() {
            entries.push(DepEntry {
                package_name,
                crate_name,
                crate_version,
                declared_range,
                installed_version,
                status: DepEntryStatus::Unbound,
                suggested_range: None,
            });
            continue;
        }
        let suggested_range = Some(suggested_range_of(&crate_version));
        let crate_minor = minor_of(&crate_version);
        let status = if !installed_version.is_empty() && minor_of(&installed_version) != crate_minor
        {
            DepEntryStatus::Drift
        } else if range_crosses_minor(&declared_range) {
            DepEntryStatus::Loose
        } else {
            DepEntryStatus::Ok
        };
        entries.push(DepEntry {
            package_name,
            crate_name,
            crate_version,
            declared_range,
            installed_version,
            status,
            suggested_range,
        });
    }
    Ok(DepInspection {
        applicable: true,
        entries,
    })
}

/// Inspect applications one by one, never aborting on a single failure.
pub fn check_dependency_parity(candidates: &[AppDepCandidate]) -> Result<Vec<AppDepReport>> {
    let mut reports = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        if let Some(reason) = &candidate.unavailable_reason {
            reports.push(AppDepReport {
                app_name: candidate.app_name.clone(),
                app_dir: candidate.app_dir.to_string_lossy().into_owned(),
                status: AppDepStatus::Unavailable,
                detail: reason.clone(),
                entries: Vec::new(),
            });
            continue;
        }
        let inspection = inspect_app_deps(&candidate.app_dir)?;
        let status = if !inspection.applicable {
            AppDepStatus::Skipped
        } else if inspection
            .entries
            .iter()
            .any(|entry| entry.status == DepEntryStatus::Drift)
        {
            AppDepStatus::Failing
        } else if inspection
            .entries
            .iter()
            .any(|entry| entry.status == DepEntryStatus::Loose)
        {
            AppDepStatus::Loose
        } else {
            AppDepStatus::Ok
        };
        reports.push(AppDepReport {
            app_name: candidate.app_name.clone(),
            app_dir: candidate.app_dir.to_string_lossy().into_owned(),
            status,
            detail: if status == AppDepStatus::Skipped {
                "不依赖 Tauri 前端包".to_string()
            } else {
                String::new()
            },
            entries: inspection.entries,
        });
    }
    Ok(reports)
}

fn quoted_field(block: &str, field: &str) -> Option<String> {
    for line in block.lines() {
        let trimmed = line.trim_start();
        let prefix = format!("{field} = \"");
        if let Some(rest) = trimmed.strip_prefix(&prefix) {
            let end = rest.find('"').unwrap_or(rest.len());
            return Some(rest[..end].to_string());
        }
    }
    None
}

fn read_json_file(path: &Path, label: &str) -> Result<Value> {
    let text = fs::read_to_string(path).map_err(|error| {
        FwReleaseError::io(format!("读取 {label} 失败：{}", path.display()), error)
    })?;
    serde_json::from_str(&text)
        .map_err(|error| FwReleaseError::Validation(format!("解析 {label} 失败：{error}")))
}

/// Merge `dependencies` and `devDependencies`; the latter wins on collisions.
fn declared_dependencies(manifest: &Value) -> HashMap<String, Value> {
    let mut declared = HashMap::new();
    for field in ["dependencies", "devDependencies"] {
        let Some(object) = manifest.get(field).and_then(Value::as_object) else {
            continue;
        };
        for (name, range) in object {
            declared.insert(name.clone(), range.clone());
        }
    }
    declared
}

fn read_installed_version(app_dir: &Path, package_name: &str) -> String {
    let mut manifest = app_dir.join("node_modules");
    for segment in package_name.split('/') {
        manifest = manifest.join(segment);
    }
    manifest = manifest.join("package.json");
    if !manifest.is_file() {
        return String::new();
    }
    let Ok(text) = fs::read_to_string(&manifest) else {
        return String::new();
    };
    let Ok(payload) = serde_json::from_str::<Value>(&text) else {
        return String::new();
    };
    match payload.get("version") {
        Some(Value::Null) | None => String::new(),
        Some(value) => value_text(value),
    }
}

fn suggested_range_of(crate_version: &str) -> String {
    let segments: Vec<&str> = crate_version.split('.').collect();
    let major = segments.first().copied().unwrap_or_default();
    let minor = segments.get(1).copied().unwrap_or_default();
    format!("~{major}.{minor}.0")
}

fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_cargo_lock(app_dir: &Path, crates: &[(&str, &str)]) {
        fs::create_dir_all(app_dir.join("src-tauri")).unwrap();
        let blocks: Vec<String> = crates
            .iter()
            .map(|(name, version)| {
                format!("[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n")
            })
            .collect();
        fs::write(app_dir.join(CARGO_LOCK_RELATIVE_PATH), blocks.join("\n")).unwrap();
    }

    fn write_installed(app_dir: &Path, package_name: &str, version: &str) {
        let mut manifest_dir = app_dir.join("node_modules");
        for segment in package_name.split('/') {
            manifest_dir = manifest_dir.join(segment);
        }
        fs::create_dir_all(&manifest_dir).unwrap();
        fs::write(
            manifest_dir.join("package.json"),
            serde_json::json!({ "name": package_name, "version": version }).to_string(),
        )
        .unwrap();
    }

    fn create_app(
        root: &Path,
        name: &str,
        deps: Value,
        installed: &[(&str, &str)],
        crates: &[(&str, &str)],
    ) -> PathBuf {
        let app_dir = root.join(name);
        fs::create_dir_all(&app_dir).unwrap();
        fs::write(
            app_dir.join("package.json"),
            serde_json::json!({ "name": format!("app-{name}"), "dependencies": deps }).to_string(),
        )
        .unwrap();
        write_cargo_lock(&app_dir, crates);
        for (package_name, version) in installed {
            write_installed(&app_dir, package_name, version);
        }
        app_dir
    }

    fn statuses(inspection: &DepInspection) -> Vec<DepEntryStatus> {
        inspection
            .entries
            .iter()
            .map(|entry| entry.status)
            .collect()
    }

    #[test]
    fn npm_package_names_map_to_crates_and_minors_are_extracted() {
        assert_eq!(crate_name_for_npm_package("@tauri-apps/api"), "tauri");
        assert_eq!(crate_name_for_npm_package("@tauri-apps/cli"), "tauri");
        assert_eq!(
            crate_name_for_npm_package("@tauri-apps/plugin-clipboard-manager"),
            "tauri-plugin-clipboard-manager"
        );
        assert_eq!(minor_of("2.11.5"), "2.11");
        assert_eq!(minor_of("2"), "");

        assert!(!range_crosses_minor("~2.11.0"));
        assert!(!range_crosses_minor("2.11.1"));
        assert!(range_crosses_minor("^2.11.0"));
        assert!(range_crosses_minor("*"));
    }

    #[test]
    fn installed_minor_mismatch_drifts_and_wide_ranges_only_warn() {
        let root = tempfile::tempdir().unwrap();

        let drift_dir = create_app(
            root.path(),
            "drift",
            serde_json::json!({ "@tauri-apps/api": "~2.11.0" }),
            &[("@tauri-apps/api", "2.12.5")],
            &[("tauri", "2.11.1")],
        );
        let drifted = inspect_app_deps(&drift_dir).unwrap();
        assert_eq!(drifted.entries[0].status, DepEntryStatus::Drift);
        assert_eq!(
            drifted.entries[0].suggested_range.as_deref(),
            Some("~2.11.0")
        );

        let loose_dir = create_app(
            root.path(),
            "loose",
            serde_json::json!({ "@tauri-apps/api": "^2.11.0" }),
            &[("@tauri-apps/api", "2.11.1")],
            &[("tauri", "2.11.1")],
        );
        assert_eq!(
            statuses(&inspect_app_deps(&loose_dir).unwrap()),
            vec![DepEntryStatus::Loose]
        );

        let ok_dir = create_app(
            root.path(),
            "ok",
            serde_json::json!({
                "@tauri-apps/api": "~2.11.0",
                "@tauri-apps/plugin-clipboard-manager": "~2.3.0"
            }),
            &[
                ("@tauri-apps/api", "2.11.1"),
                ("@tauri-apps/plugin-clipboard-manager", "2.3.3"),
            ],
            &[
                ("tauri", "2.11.1"),
                ("tauri-plugin-clipboard-manager", "2.3.2"),
            ],
        );
        assert_eq!(
            statuses(&inspect_app_deps(&ok_dir).unwrap()),
            vec![DepEntryStatus::Ok, DepEntryStatus::Ok]
        );
    }

    #[test]
    fn missing_crate_is_unbound_and_plain_projects_are_skipped() {
        let root = tempfile::tempdir().unwrap();

        let unbound_dir = create_app(
            root.path(),
            "unbound",
            serde_json::json!({ "@tauri-apps/api": "~2.11.0" }),
            &[("@tauri-apps/api", "2.11.1")],
            &[],
        );
        let unbound = inspect_app_deps(&unbound_dir).unwrap();
        assert_eq!(statuses(&unbound), vec![DepEntryStatus::Unbound]);
        assert_eq!(unbound.entries[0].suggested_range, None);

        let plain_dir = root.path().join("plain");
        fs::create_dir_all(&plain_dir).unwrap();
        fs::write(
            plain_dir.join("package.json"),
            serde_json::json!({ "dependencies": { "react": "^18.0.0" } }).to_string(),
        )
        .unwrap();
        assert!(!inspect_app_deps(&plain_dir).unwrap().applicable);
    }

    #[test]
    fn aggregate_reports_cover_failing_loose_skipped_and_unavailable() {
        let root = tempfile::tempdir().unwrap();

        let failing = create_app(
            root.path(),
            "failing",
            serde_json::json!({ "@tauri-apps/api": "~2.11.0" }),
            &[("@tauri-apps/api", "2.12.5")],
            &[("tauri", "2.11.0")],
        );
        let loose = create_app(
            root.path(),
            "loose",
            serde_json::json!({ "@tauri-apps/api": "^2.11.0" }),
            &[("@tauri-apps/api", "2.11.1")],
            &[("tauri", "2.11.0")],
        );
        let aligned = create_app(
            root.path(),
            "aligned",
            serde_json::json!({ "@tauri-apps/api": "~2.11.0" }),
            &[("@tauri-apps/api", "2.11.1")],
            &[("tauri", "2.11.0")],
        );
        let plain = root.path().join("plain");
        fs::create_dir_all(&plain).unwrap();
        fs::write(
            plain.join("package.json"),
            serde_json::json!({ "dependencies": { "react": "^18.0.0" } }).to_string(),
        )
        .unwrap();

        let reports = check_dependency_parity(&[
            AppDepCandidate {
                app_name: "failing".into(),
                app_dir: failing,
                unavailable_reason: None,
            },
            AppDepCandidate {
                app_name: "loose".into(),
                app_dir: loose,
                unavailable_reason: None,
            },
            AppDepCandidate {
                app_name: "aligned".into(),
                app_dir: aligned,
                unavailable_reason: None,
            },
            AppDepCandidate {
                app_name: "plain".into(),
                app_dir: plain,
                unavailable_reason: None,
            },
            AppDepCandidate {
                app_name: "gone".into(),
                app_dir: root.path().join("gone"),
                unavailable_reason: Some("应用目录不存在".into()),
            },
        ])
        .unwrap();
        let summary: Vec<(&str, AppDepStatus)> = reports
            .iter()
            .map(|report| (report.app_name.as_str(), report.status))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("failing", AppDepStatus::Failing),
                ("loose", AppDepStatus::Loose),
                ("aligned", AppDepStatus::Ok),
                ("plain", AppDepStatus::Skipped),
                ("gone", AppDepStatus::Unavailable),
            ]
        );
        assert_eq!(reports[3].detail, "不依赖 Tauri 前端包");
        assert_eq!(reports[4].detail, "应用目录不存在");
        assert!(reports[3].entries.is_empty());
        assert!(reports[4].entries.is_empty());
    }

    #[test]
    fn unbound_entries_omit_suggested_range_in_json() {
        let root = tempfile::tempdir().unwrap();
        let unbound_dir = create_app(
            root.path(),
            "unbound",
            serde_json::json!({ "@tauri-apps/api": "~2.11.0" }),
            &[],
            &[],
        );
        let entry = inspect_app_deps(&unbound_dir).unwrap().entries.remove(0);
        let json = serde_json::to_value(&entry).unwrap();
        assert!(json.get("suggestedRange").is_none());
        assert_eq!(json["status"], serde_json::json!("unbound"));

        let bound = create_app(
            root.path(),
            "bound",
            serde_json::json!({ "@tauri-apps/api": "~2.11.0" }),
            &[],
            &[("tauri", "2.11.0")],
        );
        let entry = inspect_app_deps(&bound).unwrap().entries.remove(0);
        let json = serde_json::to_value(&entry).unwrap();
        assert_eq!(json["suggestedRange"], serde_json::json!("~2.11.0"));
    }

    #[test]
    fn crate_versions_keep_first_occurrence() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("Cargo.lock");
        fs::write(
            &lock,
            "version = 4\n\n[[package]]\nname = \"tauri\"\nversion = \"2.11.1\"\n\n[[package]]\nname = \"tauri\"\nversion = \"2.12.0\"\n",
        )
        .unwrap();
        let versions = read_crate_versions(&lock).unwrap();
        assert_eq!(versions.get("tauri").map(String::as_str), Some("2.11.1"));

        assert!(read_crate_versions(&dir.path().join("missing.lock"))
            .unwrap_err()
            .to_string()
            .contains("读取 Cargo.lock 失败"));
    }

    #[test]
    fn dev_dependencies_participate_and_exact_versions_stay_ok() {
        let root = tempfile::tempdir().unwrap();
        let app_dir = root.path().join("dev-only");
        fs::create_dir_all(&app_dir).unwrap();
        fs::write(
            app_dir.join("package.json"),
            serde_json::json!({
                "devDependencies": { "@tauri-apps/cli": "2.11.4" }
            })
            .to_string(),
        )
        .unwrap();
        write_cargo_lock(&app_dir, &[("tauri", "2.11.1")]);

        let inspection = inspect_app_deps(&app_dir).unwrap();
        assert!(inspection.applicable);
        assert_eq!(statuses(&inspection), vec![DepEntryStatus::Ok]);
        assert_eq!(inspection.entries[0].declared_range, "2.11.4");
        assert_eq!(inspection.entries[0].installed_version, "");
    }
}
