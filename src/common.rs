//! Shared store value rules and artifact facts.
//!
//! Everything here is pure domain logic: app ids, strict semver, relative
//! package paths, store icon data URLs, file digests and executable lookup
//! (including Windows `.exe` / `.cmd` / `.bat` shims).

use std::cmp::Ordering;
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{FwReleaseError, Result};

/// Maximum accepted length of a catalog icon data URL.
pub const CATALOG_ICON_MAX_DATA_URL_LEN: usize = 200_000;

/// Directory inside a store package that carries the store icon.
pub const STORE_ICON_DIR: &str = "assets";

const ICON_EXTENSIONS: [&str; 2] = ["png", "svg"];

/// Store catalog icon payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogIcon {
    /// Icon payload kind; always `data` today.
    #[serde(rename = "type")]
    pub icon_type: String,
    /// `data:<mime>;base64,...` URL.
    #[serde(rename = "dataUrl")]
    pub data_url: String,
}

/// Facts about a packaged artifact file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactFacts {
    /// Absolute artifact path.
    pub path: PathBuf,
    /// Artifact file name without directories.
    pub file_name: String,
    /// Artifact size in bytes.
    pub size_bytes: u64,
    /// Lower-case hex SHA-256 digest.
    pub sha256: String,
}

/// Whether `value` is a safe app id (`^[A-Za-z0-9_-]+$` after trimming).
pub fn is_safe_id(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty()
        && trimmed.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '_' || character == '-'
        })
}

/// Validate a strict `owner/repo` GitHub repository slug (no URL scheme, no `.git` suffix).
///
/// Returns the normalized `owner/repo` string when valid.
pub fn parse_owner_repo_strict(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let (owner, repo) = trimmed.split_once('/')?;
    if repo.contains('/') {
        return None;
    }
    if !is_valid_github_owner(owner) || !is_valid_github_repo(repo) {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

fn is_valid_github_owner(owner: &str) -> bool {
    !owner.is_empty()
        && owner.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '-' || character == '_'
        })
}

fn is_valid_github_repo(repo: &str) -> bool {
    !repo.is_empty()
        && repo != "."
        && repo != ".."
        && !repo.ends_with(".git")
        && repo.chars().all(|character| {
            character.is_ascii_alphanumeric()
                || character == '-'
                || character == '_'
                || character == '.'
        })
}

/// Parse a GitHub repository identifier into `owner/repo`.
///
/// Supports:
/// - `owner/repo`
/// - `https://github.com/owner/repo(.git)`
/// - `git@github.com:owner/repo(.git)`
/// - `ssh://git@github.com/owner/repo(.git)`
pub fn parse_github_owner_repo(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(FwReleaseError::Validation(
            "GitHub 仓库标识不能为空，请提供 owner/repo 或 GitHub 远程地址".to_string(),
        ));
    }

    if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "https://github.com/")
        .or_else(|| strip_prefix_ignore_ascii_case(trimmed, "git@github.com:"))
        .or_else(|| strip_prefix_ignore_ascii_case(trimmed, "ssh://git@github.com/"))
    {
        let cleaned = rest.trim_end_matches('/');
        let without_git = cleaned.strip_suffix(".git").unwrap_or(cleaned);
        return parse_owner_repo_strict(without_git).ok_or_else(|| {
            FwReleaseError::Validation(format!(
                "GitHub 仓库地址格式无效，无法解析为 owner/repo：{trimmed}"
            ))
        });
    }

    if trimmed.contains("://") || trimmed.contains('@') || trimmed.contains(':') {
        return Err(FwReleaseError::Validation(format!(
            "不支持非 GitHub 仓库地址：{trimmed}（仅支持 github.com 或 owner/repo）"
        )));
    }

    parse_owner_repo_strict(trimmed).ok_or_else(|| {
        FwReleaseError::Validation(format!(
            "GitHub 仓库标识必须是有效的 owner/repo 格式：{trimmed}"
        ))
    })
}

fn strip_prefix_ignore_ascii_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

/// Resolve `owner/repo` from `git -C <repo_dir> remote get-url origin`.
///
/// Fails fast with a clear Chinese error if `repo_dir` is not a git repository,
/// lacks an `origin` remote, or points at a non-GitHub host.
pub fn resolve_git_origin_repo(repo_dir: &Path) -> Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .args(["remote", "get-url", "origin"])
        .output()
        .map_err(|error| {
            FwReleaseError::Runner(format!(
                "执行 git 获取仓库 origin 远程地址失败（{}）：{error}",
                repo_dir.display()
            ))
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        let reason = if detail.is_empty() {
            format!("退出码 {:?}", output.status.code())
        } else {
            detail.to_string()
        };
        return Err(FwReleaseError::Validation(format!(
            "无法从仓库目录 {} 解析 git origin 远程地址：{reason}；请确认仓库已配置 GitHub origin 远程，或通过 --release-repo <OWNER/REPO> 显式指定",
            repo_dir.display()
        )));
    }

    let remote_url = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if remote_url.is_empty() {
        return Err(FwReleaseError::Validation(format!(
            "仓库目录 {} 的 git origin 远程地址为空；请配置 GitHub origin 远程，或通过 --release-repo <OWNER/REPO> 显式指定",
            repo_dir.display()
        )));
    }

    parse_github_owner_repo(&remote_url).map_err(|error| {
        FwReleaseError::Validation(format!(
            "仓库目录 {} 的 git origin 不是有效的 GitHub 仓库（{remote_url}）：{error}；请改用 GitHub 远程或通过 --release-repo <OWNER/REPO> 显式指定",
            repo_dir.display()
        ))
    })
}

/// Parse a strict `x.y.z` version (no leading zeroes); returns the trimmed text.
pub fn parse_semver_strict(raw: &str) -> Option<String> {
    let value = raw.trim();
    let segments: Vec<&str> = value.split('.').collect();
    if segments.len() != 3 {
        return None;
    }
    let valid = segments.iter().all(|segment| {
        !segment.is_empty()
            && segment.chars().all(|character| character.is_ascii_digit())
            && (*segment == "0" || !segment.starts_with('0'))
    });
    valid.then(|| value.to_string())
}

/// Compare two strict `x.y.z` versions.
pub fn compare_semver_strict(left: &str, right: &str) -> Result<Ordering> {
    let left_version = parse_semver_strict(left).ok_or_else(|| {
        FwReleaseError::Validation(format!("版本号必须是 x.y.z 格式: {left} / {right}"))
    })?;
    let right_version = parse_semver_strict(right).ok_or_else(|| {
        FwReleaseError::Validation(format!("版本号必须是 x.y.z 格式: {left} / {right}"))
    })?;
    for (left_segment, right_segment) in left_version.split('.').zip(right_version.split('.')) {
        let ordering = compare_numeric_segment(left_segment, right_segment);
        if ordering != Ordering::Equal {
            return Ok(ordering);
        }
    }
    Ok(Ordering::Equal)
}

/// Compare two decimal digit strings numerically without parsing to integers.
fn compare_numeric_segment(left: &str, right: &str) -> Ordering {
    left.len().cmp(&right.len()).then_with(|| left.cmp(right))
}

/// Normalize a manifest-declared relative path to forward slashes.
///
/// Rejects empty values, absolute paths (including Windows drive prefixes)
/// and `.` / `..` / empty segments.
pub fn normalize_relative_path(value: &str, field: &str) -> Result<String> {
    let normalized = value.trim().replace('\\', "/");
    if normalized.is_empty() {
        return Err(FwReleaseError::Validation(format!("{field} 不能为空")));
    }
    if normalized.starts_with('/') || has_windows_drive_prefix(&normalized) {
        return Err(FwReleaseError::Validation(format!(
            "{field} 不允许是绝对路径：{normalized}"
        )));
    }
    for segment in normalized.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(FwReleaseError::Validation(format!(
                "{field} 不安全：{normalized}"
            )));
        }
    }
    Ok(normalized)
}

fn has_windows_drive_prefix(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Store package location of an icon: `assets/<basename>`.
pub fn store_icon_package_path(icon_relative: &str) -> String {
    let normalized = icon_relative.replace('\\', "/");
    let trimmed = normalized.trim_end_matches('/');
    let basename = trimmed.rsplit('/').next().unwrap_or(trimmed);
    format!("{STORE_ICON_DIR}/{basename}")
}

/// Hash a file with SHA-256 and return the lower-case hex digest.
pub fn sha256_file_hex(file_path: &Path) -> Result<String> {
    let mut file = fs::File::open(file_path).map_err(|error| {
        FwReleaseError::io(format!("打开文件失败：{}", file_path.display()), error)
    })?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|error| {
            FwReleaseError::io(format!("读取文件失败：{}", file_path.display()), error)
        })?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Read and validate the version declared by `versionSource` under `root`.
pub fn read_version(root: &Path, version_source: &str) -> Result<String> {
    let source = normalize_relative_path(version_source, "versionSource")?;
    let file = root.join(&source);
    let payload: serde_json::Value = fs::read_to_string(&file)
        .map_err(|error| FwReleaseError::Validation(format!("读取 versionSource 失败：{error}")))
        .and_then(|text| {
            serde_json::from_str(&text).map_err(|error| {
                FwReleaseError::Validation(format!("读取 versionSource 失败：{error}"))
            })
        })?;
    let raw_version = payload.get("version").map(scalar_text).unwrap_or_default();
    let version = parse_semver_strict(&raw_version).ok_or_else(|| {
        let detail = if raw_version.trim().is_empty() {
            "(empty)".to_string()
        } else {
            raw_version.trim().to_string()
        };
        FwReleaseError::Validation(format!("versionSource 版本无效：{detail}"))
    })?;
    Ok(version)
}

/// Build a store catalog icon from a `.png` / `.svg` source file.
pub fn build_catalog_icon(root: &Path, icon_relative: &str) -> Result<CatalogIcon> {
    let icon = normalize_relative_path(icon_relative, "package.icon")?;
    let extension = Path::new(&icon)
        .extension()
        .and_then(OsStr::to_str)
        .map(str::to_ascii_lowercase);
    let mime = match extension.as_deref() {
        Some(extension) if ICON_EXTENSIONS.contains(&extension) => match extension {
            "png" => "image/png",
            _ => "image/svg+xml",
        },
        _ => {
            return Err(FwReleaseError::Validation(
                "清单 package.icon 只支持 .png 或 .svg 图标".to_string(),
            ))
        }
    };
    let file = root.join(&icon);
    let metadata = fs::metadata(&file)
        .map_err(|_| FwReleaseError::Validation(format!("图标文件不存在：{icon}")))?;
    if !metadata.is_file() || metadata.len() == 0 {
        return Err(FwReleaseError::Validation(format!(
            "图标必须是非空文件：{icon}"
        )));
    }
    let payload = fs::read(&file)
        .map_err(|error| FwReleaseError::io(format!("读取图标文件失败：{icon}"), error))?;
    let data_url = format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(payload)
    );
    if data_url.len() > CATALOG_ICON_MAX_DATA_URL_LEN {
        return Err(FwReleaseError::Validation(format!(
            "图标转为商店图标后过大：{icon}"
        )));
    }
    Ok(CatalogIcon {
        icon_type: "data".to_string(),
        data_url,
    })
}

/// Collect facts about a non-empty artifact file.
pub fn artifact_facts(artifact_path: &Path) -> Result<ArtifactFacts> {
    if artifact_path.to_string_lossy().trim().is_empty() {
        return Err(FwReleaseError::Package("缺少成品路径".to_string()));
    }
    let resolved = std::path::absolute(artifact_path).map_err(|error| {
        FwReleaseError::io(
            format!("解析成品路径失败：{}", artifact_path.display()),
            error,
        )
    })?;
    let metadata = fs::metadata(&resolved)
        .map_err(|_| FwReleaseError::Package(format!("成品文件不存在：{}", resolved.display())))?;
    if !metadata.is_file() || metadata.len() == 0 {
        return Err(FwReleaseError::Package(format!(
            "成品必须是有效文件：{}",
            resolved.display()
        )));
    }
    let file_name = resolved
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(ArtifactFacts {
        sha256: sha256_file_hex(&resolved)?,
        path: resolved,
        file_name,
        size_bytes: metadata.len(),
    })
}

/// Current UTC time formatted as RFC 3339 with millisecond precision.
///
/// Matches the reference `new Date().toISOString()` shape,
/// e.g. `2026-05-01T00:00:00.000Z`.
pub fn now_rfc3339_utc() -> String {
    let now = time::OffsetDateTime::now_utc();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        now.year(),
        now.month() as u8,
        now.day(),
        now.hour(),
        now.minute(),
        now.second(),
        now.millisecond()
    )
}

/// Resolve an executable by name (or path) through the `PATH` environment variable.
pub fn resolve_executable_in_path(name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    let dirs: Vec<PathBuf> = env::split_paths(&path_var)
        .filter(|dir| !dir.as_os_str().is_empty())
        .collect();
    resolve_executable_in_dirs(name, &dirs)
}

/// Resolve an executable by name (or path) by probing `dirs` in order.
///
/// A value that already carries a directory (absolute, drive-relative or with
/// a parent component) is probed as-is, so portable configs can point at a
/// shim directly. Bare names are probed per directory: on Windows each
/// directory is checked for `.exe` -> `.cmd` -> `.bat` -> bare, elsewhere only
/// the bare name.
pub fn resolve_executable_in_dirs(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = Path::new(trimmed);
    if candidate.is_absolute()
        || candidate.components().count() > 1
        || has_windows_drive_prefix(trimmed)
    {
        return executable_candidates(trimmed)
            .into_iter()
            .map(PathBuf::from)
            .find(|path| path.is_file());
    }
    dirs.iter().find_map(|dir| {
        executable_candidates(trimmed)
            .into_iter()
            .map(|candidate| dir.join(candidate))
            .find(|path| path.is_file())
    })
}

#[cfg(windows)]
fn executable_candidates(name: &str) -> Vec<String> {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".exe") || lower.ends_with(".cmd") || lower.ends_with(".bat") {
        return vec![name.to_string()];
    }
    vec![
        format!("{name}.exe"),
        format!("{name}.cmd"),
        format!("{name}.bat"),
        name.to_string(),
    ]
}

#[cfg(not(windows))]
fn executable_candidates(name: &str) -> Vec<String> {
    vec![name.to_string()]
}

fn scalar_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_ids_and_strict_versions() {
        assert!(is_safe_id("ai-draw_2"));
        assert!(!is_safe_id(""));
        assert!(!is_safe_id("a/b"));
        assert_eq!(parse_semver_strict(" 1.2.3 ").as_deref(), Some("1.2.3"));
        assert_eq!(parse_semver_strict("1.2"), None);
        assert_eq!(parse_semver_strict("v1.2.3"), None);
        assert_eq!(parse_semver_strict("01.2.3"), None);
        assert_eq!(parse_semver_strict("1.2.03"), None);
        assert_eq!(parse_semver_strict("0.10.0").as_deref(), Some("0.10.0"));
    }

    #[test]
    fn strict_version_ordering() {
        assert_eq!(
            compare_semver_strict("1.10.0", "1.9.9").unwrap(),
            Ordering::Greater
        );
        assert_eq!(
            compare_semver_strict("1.2.3", "1.2.3").unwrap(),
            Ordering::Equal
        );
        assert_eq!(
            compare_semver_strict("0.9.0", "1.0.0").unwrap(),
            Ordering::Less
        );
        let message = compare_semver_strict("1.2", "1.2.3")
            .unwrap_err()
            .to_string();
        assert!(message.contains("x.y.z"), "{message}");
    }

    #[test]
    fn relative_paths_are_normalized_and_guarded() {
        assert_eq!(
            normalize_relative_path("bin\\sample-app.exe", "package.windowsExecutable").unwrap(),
            "bin/sample-app.exe"
        );
        assert!(normalize_relative_path("", "versionSource")
            .unwrap_err()
            .to_string()
            .contains("versionSource 不能为空"));
        assert!(normalize_relative_path("C:/icon.png", "package.icon")
            .unwrap_err()
            .to_string()
            .contains("不允许是绝对路径"));
        assert!(
            normalize_relative_path("../sample-app.exe", "package.windowsExecutable")
                .unwrap_err()
                .to_string()
                .contains("不安全")
        );
        assert!(normalize_relative_path("assets//icon.svg", "package.icon")
            .unwrap_err()
            .to_string()
            .contains("不安全"));
    }

    #[test]
    fn store_icon_path_uses_assets_basename() {
        assert_eq!(
            store_icon_package_path("assets/icon.svg"),
            "assets/icon.svg"
        );
        assert_eq!(
            store_icon_package_path("branding/deep/logo.png"),
            "assets/logo.png"
        );
        assert_eq!(store_icon_package_path("icon.svg"), "assets/icon.svg");
    }

    #[test]
    fn sha256_digest_of_known_content() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("payload.bin");
        fs::write(&file, b"abc").unwrap();
        assert_eq!(
            sha256_file_hex(&file).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn version_source_is_read_and_validated() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("release.json"), r#"{ "version": "1.2.3" }"#).unwrap();
        assert_eq!(read_version(dir.path(), "release.json").unwrap(), "1.2.3");

        fs::write(dir.path().join("release.json"), r#"{ "version": "1.2" }"#).unwrap();
        assert!(read_version(dir.path(), "release.json")
            .unwrap_err()
            .to_string()
            .contains("versionSource 版本无效：1.2"));

        fs::write(dir.path().join("release.json"), r#"{ "version": "  " }"#).unwrap();
        assert!(read_version(dir.path(), "release.json")
            .unwrap_err()
            .to_string()
            .contains("versionSource 版本无效：(empty)"));

        assert!(read_version(dir.path(), "missing.json")
            .unwrap_err()
            .to_string()
            .contains("读取 versionSource 失败"));
    }

    #[test]
    fn catalog_icon_is_built_from_png_and_svg() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("assets")).unwrap();
        fs::write(dir.path().join("assets/icon.png"), b"png").unwrap();
        let icon = build_catalog_icon(dir.path(), "assets\\icon.png").unwrap();
        assert_eq!(icon.icon_type, "data");
        assert_eq!(icon.data_url, "data:image/png;base64,cG5n");

        fs::write(dir.path().join("assets/icon.SVG"), b"<svg/>").unwrap();
        let icon = build_catalog_icon(dir.path(), "assets/icon.SVG").unwrap();
        assert_eq!(icon.data_url, "data:image/svg+xml;base64,PHN2Zy8+");
    }

    #[test]
    fn catalog_icon_rejects_bad_inputs() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("assets")).unwrap();
        fs::write(dir.path().join("assets/icon.ico"), b"ico").unwrap();
        assert!(build_catalog_icon(dir.path(), "assets/icon.ico")
            .unwrap_err()
            .to_string()
            .contains("只支持 .png 或 .svg"));
        assert!(build_catalog_icon(dir.path(), "assets/missing.png")
            .unwrap_err()
            .to_string()
            .contains("图标文件不存在"));
        fs::write(dir.path().join("assets/empty.png"), b"").unwrap();
        assert!(build_catalog_icon(dir.path(), "assets/empty.png")
            .unwrap_err()
            .to_string()
            .contains("图标必须是非空文件"));
        fs::write(dir.path().join("assets/huge.png"), vec![0_u8; 160_000]).unwrap();
        assert!(build_catalog_icon(dir.path(), "assets/huge.png")
            .unwrap_err()
            .to_string()
            .contains("图标转为商店图标后过大"));
    }

    #[test]
    fn artifact_facts_report_size_name_and_digest() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample-app-1.2.3.zip");
        fs::write(&file, b"abc").unwrap();
        let facts = artifact_facts(&file).unwrap();
        assert_eq!(facts.file_name, "sample-app-1.2.3.zip");
        assert_eq!(facts.size_bytes, 3);
        assert_eq!(
            facts.sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(facts.path.is_absolute());

        assert!(artifact_facts(Path::new(""))
            .unwrap_err()
            .to_string()
            .contains("缺少成品路径"));
        assert!(artifact_facts(&dir.path().join("missing.zip"))
            .unwrap_err()
            .to_string()
            .contains("成品文件不存在"));
        let empty = dir.path().join("empty.zip");
        fs::write(&empty, b"").unwrap();
        assert!(artifact_facts(&empty)
            .unwrap_err()
            .to_string()
            .contains("成品必须是有效文件"));
    }

    #[test]
    fn utc_timestamp_matches_iso_shape() {
        let timestamp = now_rfc3339_utc();
        assert_eq!(timestamp.len(), 24, "{timestamp}");
        let bytes: Vec<char> = timestamp.chars().collect();
        assert_eq!(bytes[4], '-');
        assert_eq!(bytes[7], '-');
        assert_eq!(bytes[10], 'T');
        assert_eq!(bytes[13], ':');
        assert_eq!(bytes[16], ':');
        assert_eq!(bytes[19], '.');
        assert_eq!(bytes[23], 'Z');
        assert!(
            bytes[20..23].iter().all(char::is_ascii_digit),
            "{timestamp}"
        );
    }

    #[test]
    fn executable_lookup_prefers_extension_probe_order() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = vec![dir.path().to_path_buf()];

        assert!(resolve_executable_in_dirs("demo-tool", &dirs).is_none());

        #[cfg(windows)]
        {
            fs::write(dir.path().join("demo-tool.bat"), b"").unwrap();
            assert_eq!(
                resolve_executable_in_dirs("demo-tool", &dirs).unwrap(),
                dir.path().join("demo-tool.bat")
            );
            fs::write(dir.path().join("demo-tool.cmd"), b"").unwrap();
            assert_eq!(
                resolve_executable_in_dirs("demo-tool", &dirs).unwrap(),
                dir.path().join("demo-tool.cmd")
            );
            fs::write(dir.path().join("demo-tool.exe"), b"").unwrap();
            assert_eq!(
                resolve_executable_in_dirs("demo-tool", &dirs).unwrap(),
                dir.path().join("demo-tool.exe")
            );
            assert_eq!(
                resolve_executable_in_dirs("demo-tool.exe", &dirs).unwrap(),
                dir.path().join("demo-tool.exe")
            );
        }

        #[cfg(not(windows))]
        {
            fs::write(dir.path().join("demo-tool"), b"").unwrap();
            assert_eq!(
                resolve_executable_in_dirs("demo-tool", &dirs).unwrap(),
                dir.path().join("demo-tool")
            );
            fs::write(dir.path().join("demo-tool.cmd"), b"").unwrap();
            assert_eq!(
                resolve_executable_in_dirs("demo-tool", &dirs).unwrap(),
                dir.path().join("demo-tool")
            );
        }
    }

    #[test]
    fn executable_lookup_honors_directory_order() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let dirs = vec![first.path().to_path_buf(), second.path().to_path_buf()];

        fs::write(second.path().join("shared-tool"), b"").unwrap();
        assert_eq!(
            resolve_executable_in_dirs("shared-tool", &dirs).unwrap(),
            second.path().join("shared-tool")
        );
        fs::write(first.path().join("shared-tool"), b"").unwrap();
        assert_eq!(
            resolve_executable_in_dirs("shared-tool", &dirs).unwrap(),
            first.path().join("shared-tool")
        );
    }

    #[test]
    fn executable_lookup_accepts_direct_paths_and_ignores_missing_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let direct = dir.path().join("shim");
        fs::write(&direct, b"").unwrap();
        let direct_text = direct.to_string_lossy().into_owned();
        assert_eq!(
            resolve_executable_in_dirs(&direct_text, &[]).unwrap(),
            direct
        );

        let missing = dir.path().join("missing");
        let missing_text = missing.to_string_lossy().into_owned();
        assert!(resolve_executable_in_dirs(&missing_text, &[]).is_none());
        assert!(resolve_executable_in_dirs("   ", &[]).is_none());
    }

    #[test]
    fn parse_github_owner_repo_supports_all_github_forms() {
        assert_eq!(
            parse_github_owner_repo("noelle-silva/fast-window-plugins-download").unwrap(),
            "noelle-silva/fast-window-plugins-download"
        );
        assert_eq!(
            parse_github_owner_repo("  my_org/my.repo-1  ").unwrap(),
            "my_org/my.repo-1"
        );
        assert_eq!(
            parse_github_owner_repo("https://github.com/noelle-silva/ai-draw").unwrap(),
            "noelle-silva/ai-draw"
        );
        assert_eq!(
            parse_github_owner_repo("https://github.com/noelle-silva/ai-draw.git").unwrap(),
            "noelle-silva/ai-draw"
        );
        assert_eq!(
            parse_github_owner_repo("HTTPS://GitHub.com/noelle-silva/ai-draw.git/").unwrap(),
            "noelle-silva/ai-draw"
        );
        assert_eq!(
            parse_github_owner_repo("git@github.com:noelle-silva/ai-draw").unwrap(),
            "noelle-silva/ai-draw"
        );
        assert_eq!(
            parse_github_owner_repo("git@github.com:noelle-silva/ai-draw.git").unwrap(),
            "noelle-silva/ai-draw"
        );
        assert_eq!(
            parse_github_owner_repo("ssh://git@github.com/noelle-silva/ai-draw").unwrap(),
            "noelle-silva/ai-draw"
        );
        assert_eq!(
            parse_github_owner_repo("ssh://git@github.com/noelle-silva/ai-draw.git").unwrap(),
            "noelle-silva/ai-draw"
        );
    }

    #[test]
    fn parse_github_owner_repo_rejects_non_github_and_malformed_inputs() {
        for bad in [
            "",
            "   ",
            "only-owner",
            "owner/",
            "/repo",
            "owner/repo/extra",
            "owner/..",
            "owner/.",
            "owner/repo.git",
            "github.com/repo",
            "https://github.com/owner/repo/extra",
            "https://github.com/owner/.git",
        ] {
            assert!(
                parse_github_owner_repo(bad).is_err(),
                "should reject: {bad}"
            );
        }

        for non_github in [
            "https://gitlab.com/org/repo.git",
            "git@gitlab.com:org/repo.git",
            "ssh://git@bitbucket.org/org/repo.git",
            "http://github.com/org/repo.git",
            "file:///tmp/repo.git",
        ] {
            let err = parse_github_owner_repo(non_github).unwrap_err().to_string();
            assert!(
                err.contains("非 GitHub"),
                "unexpected error for {non_github}: {err}"
            );
        }
    }

    #[test]
    fn resolve_git_origin_repo_parses_origin_and_rejects_non_github() {
        let dir = tempfile::tempdir().unwrap();
        let repo_dir = dir.path().join("repo");
        fs::create_dir_all(&repo_dir).unwrap();

        // Not a git repository yet.
        let not_git_err = resolve_git_origin_repo(&repo_dir).unwrap_err().to_string();
        assert!(not_git_err.contains("git origin"), "{not_git_err}");
        assert!(not_git_err.contains("--release-repo"), "{not_git_err}");

        assert!(Command::new("git")
            .arg("-C")
            .arg(&repo_dir)
            .arg("init")
            .output()
            .unwrap()
            .status
            .success());

        // Git repo without origin.
        let no_origin_err = resolve_git_origin_repo(&repo_dir).unwrap_err().to_string();
        assert!(no_origin_err.contains("git origin"), "{no_origin_err}");

        // Valid GitHub SSH origin.
        assert!(Command::new("git")
            .arg("-C")
            .arg(&repo_dir)
            .args([
                "remote",
                "add",
                "origin",
                "git@github.com:noelle-silva/ai-draw.git"
            ])
            .output()
            .unwrap()
            .status
            .success());
        assert_eq!(
            resolve_git_origin_repo(&repo_dir).unwrap(),
            "noelle-silva/ai-draw"
        );

        // Switch origin to a non-GitHub host.
        assert!(Command::new("git")
            .arg("-C")
            .arg(&repo_dir)
            .args([
                "remote",
                "set-url",
                "origin",
                "https://gitlab.com/noelle-silva/ai-draw.git"
            ])
            .output()
            .unwrap()
            .status
            .success());
        let non_github_err = resolve_git_origin_repo(&repo_dir).unwrap_err().to_string();
        assert!(
            non_github_err.contains("不是有效的 GitHub 仓库"),
            "{non_github_err}"
        );
        assert!(
            non_github_err.contains("--release-repo"),
            "{non_github_err}"
        );
    }
}
