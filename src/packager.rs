//! Store package construction: safe unpacking, deterministic ZIP output,
//! exploded overlays and the `pack_store_package` pipeline.
//!
//! T01 fixes the module surface; T02 implements the bodies.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::Result;

/// Output form of a store package.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageForm {
    /// Deterministic Deflate ZIP written to the output directory.
    Archive,
    /// Exploded directory tree overlaid into the output directory.
    Exploded,
}

/// Result of packaging a store package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackResult {
    /// Absolute output path (archive file or exploded directory).
    pub path: PathBuf,
    /// Output file or directory name.
    pub name: String,
    /// SHA-256 of the archive; absent for exploded packages.
    pub sha256: Option<String>,
    /// Archive size in bytes; absent for exploded packages.
    pub size_bytes: Option<u64>,
}

/// Unpack a ZIP archive into `target_dir`, rejecting unsafe entry names.
pub fn unpack_zip_safe(_archive_path: &Path, _target_dir: &Path) -> Result<()> {
    todo!("implemented in T02")
}

/// Pack `source_dir` into a deterministic Deflate ZIP at `target_path`.
pub fn pack_zip_dir(_source_dir: &Path, _target_path: &Path) -> Result<()> {
    todo!("implemented in T02")
}

/// Copy `source_dir` over `target_dir`, preserving unrelated existing entries.
pub fn overlay_copy_tree(_source_dir: &Path, _target_dir: &Path) -> Result<()> {
    todo!("implemented in T02")
}

/// Turn a raw packaged artifact into a FastWindow store package.
pub fn pack_store_package(
    _app_dir: &Path,
    _raw_zip: &Path,
    _form: PackageForm,
    _out_dir: Option<&Path>,
) -> Result<PackResult> {
    todo!("implemented in T02")
}
