//! Subprocess clients wrapping the delegated `eucli-run` and `eucli-release`
//! CLIs.
//!
//! T01 fixes the module surface; T03 implements the bodies.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::error::Result;

/// A `eucli-release publish` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleasePublishRequest {
    /// Resolved `eucli-release` executable.
    pub release_bin: String,
    /// Optional explicit `eucli-release` config path.
    pub release_config: Option<PathBuf>,
    /// Release target name.
    pub target: String,
    /// Application id.
    pub id: String,
    /// Application version.
    pub version: String,
    /// Artifact to upload.
    pub asset: PathBuf,
    /// Temporary catalog entry JSON file.
    pub entry_json_path: PathBuf,
    /// Whether to force an existing release.
    pub force: bool,
    /// Whether to run without mutating remote state.
    pub dry_run: bool,
}

/// A `eucli-release unpublish` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseUnpublishRequest {
    /// Resolved `eucli-release` executable.
    pub release_bin: String,
    /// Optional explicit `eucli-release` config path.
    pub release_config: Option<PathBuf>,
    /// Release target name.
    pub target: String,
    /// Application id.
    pub id: String,
    /// Whether to run without mutating remote state.
    pub dry_run: bool,
}

/// Client for the delegated `eucli-run` application registry CLI.
pub trait EucliRunClient {
    /// Resolve the directory of a registered application.
    fn resolve_app_dir(&self, app_id: &str, registry_override: Option<&Path>) -> Result<PathBuf>;

    /// List registered applications as JSON.
    fn list_apps_json(&self, registry_override: Option<&Path>) -> Result<Value>;
}

/// Client for the delegated `eucli-release` CLI.
pub trait EucliReleaseClient {
    /// Publish an artifact and its catalog entry.
    fn publish(&self, request: &ReleasePublishRequest) -> Result<Value>;

    /// Unpublish an application release and catalog entry.
    fn unpublish(&self, request: &ReleaseUnpublishRequest) -> Result<Value>;
}

/// `eucli-run` client backed by a subprocess.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliEucliRunClient {
    bin_name: String,
}

impl CliEucliRunClient {
    /// Build a client for the given executable name or path.
    pub fn new(bin_name: impl Into<String>) -> Self {
        Self {
            bin_name: bin_name.into(),
        }
    }

    /// Configured executable name or path.
    pub fn bin_name(&self) -> &str {
        &self.bin_name
    }
}

impl EucliRunClient for CliEucliRunClient {
    fn resolve_app_dir(&self, _app_id: &str, _registry_override: Option<&Path>) -> Result<PathBuf> {
        todo!("implemented in T03")
    }

    fn list_apps_json(&self, _registry_override: Option<&Path>) -> Result<Value> {
        todo!("implemented in T03")
    }
}

/// `eucli-release` client backed by a subprocess.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CliEucliReleaseClient;

impl CliEucliReleaseClient {
    /// Build a client; the binary is resolved from each request.
    pub fn new() -> Self {
        Self
    }
}

impl EucliReleaseClient for CliEucliReleaseClient {
    fn publish(&self, _request: &ReleasePublishRequest) -> Result<Value> {
        todo!("implemented in T03")
    }

    fn unpublish(&self, _request: &ReleaseUnpublishRequest) -> Result<Value> {
        todo!("implemented in T03")
    }
}
