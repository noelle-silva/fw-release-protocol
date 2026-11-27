//! Pure portable configuration (`config.toml` next to the executable).
//!
//! T01 fixes the module surface; T03 implements the bodies.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::Result;

/// Portable configuration shared by every subcommand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FwConfig {
    /// Default release target passed to `eucli-release`.
    #[serde(default = "default_target")]
    pub default_target: String,
    /// Optional explicit `eucli-release` executable path or name.
    #[serde(default)]
    pub eucli_release_bin: Option<String>,
    /// Optional explicit `eucli-run` executable path or name.
    #[serde(default)]
    pub eucli_run_bin: Option<String>,
}

impl Default for FwConfig {
    fn default() -> Self {
        Self {
            default_target: default_target(),
            eucli_release_bin: None,
            eucli_run_bin: None,
        }
    }
}

fn default_target() -> String {
    "fast-window".to_string()
}

/// Resolve the config file path: explicit flag first, otherwise next to the exe.
pub fn resolve_config_path(_explicit: Option<&Path>) -> Result<PathBuf> {
    todo!("implemented in T03")
}

/// Load the config, falling back to defaults when the file does not exist.
pub fn load_config(_path: &Path) -> Result<FwConfig> {
    todo!("implemented in T03")
}

/// Persist the config, creating parent directories as needed.
pub fn save_config(_path: &Path, _config: &FwConfig) -> Result<()> {
    todo!("implemented in T03")
}
