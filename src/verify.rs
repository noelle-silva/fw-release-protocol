//! Offline store package verification.
//!
//! T01 fixes the module surface; T02 implements the bodies.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::common::ArtifactFacts;
use crate::error::Result;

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

/// Locate the most recently modified artifact in `<protocol_dir>/dist`.
pub fn latest_artifact_in_dist(_protocol_dir: &Path) -> Result<PathBuf> {
    todo!("implemented in T02")
}

/// Verify a store package offline against its source manifest.
pub fn verify_store_package(
    _app_dir: &Path,
    _zip_path: Option<&Path>,
    _catalog_path: Option<&Path>,
) -> Result<VerifyResult> {
    todo!("implemented in T02")
}
