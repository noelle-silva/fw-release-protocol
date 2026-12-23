//! Pure portable configuration (`config.toml` next to the executable).
//!
//! There is deliberately no global config directory: the file always travels
//! with the executable unless an explicit `--config` path is provided.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::common;
use crate::error::{FwReleaseError, Result};

/// Default channel index repository (`owner/repo`).
pub const DEFAULT_INDEX_REPO: &str = "noelle-silva/fast-window-plugins-download";

/// Default channel index branch.
pub const DEFAULT_INDEX_BRANCH: &str = "main";

/// Default aggregate catalog file path inside the index repository.
pub const DEFAULT_INDEX_FILE: &str = "catalog.json";

/// Portable configuration shared by every subcommand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FwConfig {
    /// Default GitHub index repository (`owner/repo`) passed to `eucli-release`.
    #[serde(default = "default_index_repo")]
    pub index_repo: String,
    /// Default branch in the channel index repository.
    #[serde(default = "default_index_branch")]
    pub index_branch: String,
    /// Default relative path to the aggregate catalog JSON file in the index repository.
    #[serde(default = "default_index_file")]
    pub index_file: String,
    /// Optional explicit `eucli-release` executable path or name.
    #[serde(default)]
    pub eucli_release_bin: Option<String>,
    /// Optional explicit `eucli-run` executable path or name.
    #[serde(default)]
    pub eucli_run_bin: Option<String>,
    /// Optional external store package output root directory.
    /// Relative paths resolve against the directory containing `config.toml`.
    #[serde(default)]
    pub store_out_dir: Option<String>,
}

impl Default for FwConfig {
    fn default() -> Self {
        Self {
            index_repo: default_index_repo(),
            index_branch: default_index_branch(),
            index_file: default_index_file(),
            eucli_release_bin: None,
            eucli_run_bin: None,
            store_out_dir: None,
        }
    }
}

fn default_index_repo() -> String {
    DEFAULT_INDEX_REPO.to_string()
}

fn default_index_branch() -> String {
    DEFAULT_INDEX_BRANCH.to_string()
}

fn default_index_file() -> String {
    DEFAULT_INDEX_FILE.to_string()
}

/// Resolve the config file path: explicit flag first, otherwise next to the exe.
pub fn resolve_config_path(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(path) = explicit {
        return Ok(path.to_path_buf());
    }
    let executable = std::env::current_exe()
        .map_err(|error| FwReleaseError::io("获取当前可执行文件路径失败", error))?;
    let directory = executable.parent().ok_or(FwReleaseError::ExeDirNotFound)?;
    Ok(directory.join("config.toml"))
}

/// Load the config, falling back to defaults when the file does not exist.
pub fn load_config(path: &Path) -> Result<FwConfig> {
    if !path.exists() {
        return Ok(FwConfig::default());
    }
    let text = fs::read_to_string(path).map_err(|error| {
        FwReleaseError::io(format!("读取配置文件失败：{}", path.display()), error)
    })?;
    let config: FwConfig = toml::from_str(&text)
        .map_err(|error| FwReleaseError::Config(format!("解析配置文件失败：{error}")))?;
    validate(&config)?;
    Ok(config)
}

/// Persist the config, creating parent directories as needed.
pub fn save_config(path: &Path, config: &FwConfig) -> Result<()> {
    validate(config)?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|error| {
                FwReleaseError::io(format!("创建配置目录失败：{}", parent.display()), error)
            })?;
        }
    }
    let text = toml::to_string_pretty(config)
        .map_err(|error| FwReleaseError::Config(format!("序列化配置失败：{error}")))?;
    fs::write(path, text)
        .map_err(|error| FwReleaseError::io(format!("写入配置文件失败：{}", path.display()), error))
}

/// Validate channel index repository, branch and relative catalog file path.
pub fn validate_index_settings(
    index_repo: &str,
    index_branch: &str,
    index_file: &str,
) -> Result<(String, String, String)> {
    let trimmed_repo = index_repo.trim();
    let repo = common::parse_owner_repo_strict(trimmed_repo).ok_or_else(|| {
        FwReleaseError::Config(format!(
            "配置项 index_repo 必须是有效的 owner/repo 格式：{index_repo}"
        ))
    })?;
    if trimmed_repo != index_repo {
        return Err(FwReleaseError::Config(format!(
            "配置项 index_repo 不能包含首尾空白：{index_repo:?}"
        )));
    }

    let trimmed_branch = index_branch.trim();
    if trimmed_branch.is_empty() {
        return Err(FwReleaseError::Config(
            "配置项 index_branch 不能为空".to_string(),
        ));
    }

    let normalized_file = common::normalize_relative_path(index_file, "配置项 index_file")
        .map_err(|error| FwReleaseError::Config(error.to_string()))?;

    Ok((repo, trimmed_branch.to_string(), normalized_file))
}

fn validate(config: &FwConfig) -> Result<()> {
    validate_index_settings(&config.index_repo, &config.index_branch, &config.index_file)?;
    Ok(())
}

/// Resolve the default external store package directory for an application:
/// - If `config.store_out_dir` is configured (non-empty): `<store_out_dir>/<app_id>`
///   (relative paths resolve against the parent directory of `config_path`).
/// - Otherwise: `<config_dir>/dist/<app_id>`.
pub fn resolve_store_out_dir(
    config_path: &Path,
    config: &FwConfig,
    app_id: &str,
) -> Result<PathBuf> {
    let config_dir = config_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let root = match config.store_out_dir.as_deref().map(str::trim) {
        Some(raw) if !raw.is_empty() => {
            let base = Path::new(raw);
            if base.is_absolute() {
                base.to_path_buf()
            } else {
                config_dir.join(base)
            }
        }
        _ => config_dir.join("dist"),
    };
    let candidate = root.join(app_id);
    std::path::absolute(&candidate).map_err(|error| {
        FwReleaseError::io(
            format!("解析商店包产出目录失败：{}", candidate.display()),
            error,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_config_returns_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let config = load_config(&dir.path().join("config.toml")).unwrap();
        assert_eq!(config, FwConfig::default());
        assert_eq!(config.index_repo, DEFAULT_INDEX_REPO);
        assert_eq!(config.index_branch, DEFAULT_INDEX_BRANCH);
        assert_eq!(config.index_file, DEFAULT_INDEX_FILE);
        assert!(config.eucli_release_bin.is_none());
        assert!(config.eucli_run_bin.is_none());
        assert!(config.store_out_dir.is_none());
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("config.toml");
        let config = FwConfig {
            index_repo: "acme-org/store-index".to_string(),
            index_branch: "staging".to_string(),
            index_file: "channels/beta/catalog.json".to_string(),
            eucli_release_bin: Some("C:/tools/eucli-release.cmd".to_string()),
            eucli_run_bin: Some("eucli-run".to_string()),
            store_out_dir: Some("store-packages".to_string()),
        };

        save_config(&path, &config).unwrap();
        assert!(path.is_file());
        assert_eq!(load_config(&path).unwrap(), config);
    }

    #[test]
    fn default_store_out_dir_sits_under_config_dist() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        let resolved =
            resolve_store_out_dir(&config_path, &FwConfig::default(), "ai-draw").unwrap();
        assert_eq!(resolved, dir.path().join("dist").join("ai-draw"));
    }

    #[test]
    fn relative_store_out_dir_resolves_against_config_dir() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        let config = FwConfig {
            store_out_dir: Some(" store-packages ".to_string()),
            ..FwConfig::default()
        };
        let resolved = resolve_store_out_dir(&config_path, &config, "ai-draw").unwrap();
        assert_eq!(resolved, dir.path().join("store-packages").join("ai-draw"));
    }

    #[test]
    fn absolute_store_out_dir_is_used_verbatim() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        let external = dir.path().join("external-store");
        let config = FwConfig {
            store_out_dir: Some(external.to_string_lossy().into_owned()),
            ..FwConfig::default()
        };
        let resolved = resolve_store_out_dir(&config_path, &config, "ai-draw").unwrap();
        assert_eq!(resolved, external.join("ai-draw"));
    }

    #[test]
    fn explicit_path_wins_over_portable_location() {
        let explicit = Path::new("custom").join("config.toml");
        assert_eq!(resolve_config_path(Some(&explicit)).unwrap(), explicit);
    }

    #[test]
    fn portable_path_sits_next_to_the_executable() {
        let executable = std::env::current_exe().unwrap();
        let expected = executable.parent().unwrap().join("config.toml");
        assert_eq!(resolve_config_path(None).unwrap(), expected);
    }

    #[test]
    fn invalid_index_repo_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        for bad_repo in [
            "",
            "   ",
            "fast-window",
            "https://github.com/noelle-silva/fast-window-plugins-download",
            "owner/repo/extra",
            "owner/repo.git",
        ] {
            let config = FwConfig {
                index_repo: bad_repo.to_string(),
                ..FwConfig::default()
            };
            let save_error = save_config(&path, &config).unwrap_err();
            assert!(matches!(save_error, FwReleaseError::Config(_)));
            assert!(
                save_error.to_string().contains("index_repo"),
                "{save_error}"
            );
            assert!(!path.exists());
        }

        fs::write(&path, "index_repo = \"bad-repo\"\n").unwrap();
        let load_error = load_config(&path).unwrap_err();
        assert!(matches!(load_error, FwReleaseError::Config(_)));
        assert!(
            load_error.to_string().contains("index_repo"),
            "{load_error}"
        );
    }

    #[test]
    fn empty_index_branch_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let config = FwConfig {
            index_branch: "   ".to_string(),
            ..FwConfig::default()
        };
        let save_error = save_config(&path, &config).unwrap_err();
        assert!(matches!(save_error, FwReleaseError::Config(_)));
        assert!(save_error.to_string().contains("index_branch"));
        assert!(!path.exists());

        fs::write(&path, "index_branch = \"  \"\n").unwrap();
        let load_error = load_config(&path).unwrap_err();
        assert!(matches!(load_error, FwReleaseError::Config(_)));
        assert!(load_error.to_string().contains("index_branch"));
    }

    #[test]
    fn unsafe_index_file_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        for bad_file in [
            "",
            "   ",
            "/catalog.json",
            "C:/catalog.json",
            "../catalog.json",
            "a//b.json",
        ] {
            let config = FwConfig {
                index_file: bad_file.to_string(),
                ..FwConfig::default()
            };
            let save_error = save_config(&path, &config).unwrap_err();
            assert!(matches!(save_error, FwReleaseError::Config(_)));
            assert!(
                save_error.to_string().contains("index_file"),
                "{save_error}"
            );
            assert!(!path.exists());
        }

        fs::write(&path, "index_file = \"../catalog.json\"\n").unwrap();
        let load_error = load_config(&path).unwrap_err();
        assert!(matches!(load_error, FwReleaseError::Config(_)));
        assert!(
            load_error.to_string().contains("index_file"),
            "{load_error}"
        );
    }
}
