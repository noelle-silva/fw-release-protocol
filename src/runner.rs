//! Subprocess clients wrapping the delegated `eucli-run` and `eucli-release`
//! CLIs.
//!
//! Every call resolves its executable through the portable config value first
//! and then through `PATH` (including Windows `.exe` / `.cmd` / `.bat` shims),
//! capturing both output streams so failures stay actionable.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

use crate::common::resolve_executable_in_path;
use crate::error::{FwReleaseError, Result};

/// Default `eucli-run` executable name used when the config leaves it unset.
const DEFAULT_RUN_BIN: &str = "eucli-run";

/// Default `eucli-release` executable name used when a request leaves it unset.
const DEFAULT_RELEASE_BIN: &str = "eucli-release";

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

impl Default for CliEucliRunClient {
    fn default() -> Self {
        Self::new(DEFAULT_RUN_BIN)
    }
}

impl EucliRunClient for CliEucliRunClient {
    fn resolve_app_dir(&self, app_id: &str, registry_override: Option<&Path>) -> Result<PathBuf> {
        let executable = resolve_bin(Some(&self.bin_name), DEFAULT_RUN_BIN)?;
        let action = format!("path {app_id}");
        let mut args: Vec<OsString> = Vec::new();
        push_registry_arg(&mut args, registry_override);
        args.push("path".into());
        args.push(app_id.into());

        let output = run_tool(&executable, &args, DEFAULT_RUN_BIN, &action)?;
        if !output.status.success() {
            return Err(failed_output(DEFAULT_RUN_BIN, &action, &output));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let trimmed = stdout.trim();
        let directory = PathBuf::from(trimmed);
        if trimmed.is_empty() || !directory.is_dir() {
            return Err(FwReleaseError::Runner(format!(
                "{DEFAULT_RUN_BIN} {action} 返回了无效目录：{trimmed:?}"
            )));
        }
        Ok(directory)
    }

    fn list_apps_json(&self, registry_override: Option<&Path>) -> Result<Value> {
        let executable = resolve_bin(Some(&self.bin_name), DEFAULT_RUN_BIN)?;
        let action = "list --json";
        let mut args: Vec<OsString> = Vec::new();
        push_registry_arg(&mut args, registry_override);
        args.push("list".into());
        args.push("--json".into());

        let output = run_tool(&executable, &args, DEFAULT_RUN_BIN, action)?;
        match output.status.code() {
            Some(0) => parse_stdout_json(DEFAULT_RUN_BIN, action, &output),
            // `eucli-run list --json` still prints a valid JSON array when some
            // registered repositories are broken; that payload is accepted.
            Some(1) => {
                let value = parse_stdout_json(DEFAULT_RUN_BIN, action, &output)?;
                if value.is_array() {
                    Ok(value)
                } else {
                    Err(FwReleaseError::Runner(format!(
                        "{DEFAULT_RUN_BIN} {action} 在退出码 1 下没有返回 JSON 数组：{value}"
                    )))
                }
            }
            _ => Err(failed_output(DEFAULT_RUN_BIN, action, &output)),
        }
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
    fn publish(&self, request: &ReleasePublishRequest) -> Result<Value> {
        let executable = resolve_bin(Some(&request.release_bin), DEFAULT_RELEASE_BIN)?;
        let action = "publish";
        let mut args: Vec<OsString> = Vec::new();
        push_release_config_arg(&mut args, request.release_config.as_deref());
        args.push("--target".into());
        args.push(request.target.as_str().into());
        args.push("publish".into());
        args.push("--id".into());
        args.push(request.id.as_str().into());
        args.push("--version".into());
        args.push(request.version.as_str().into());
        args.push("--asset".into());
        args.push(request.asset.as_os_str().to_owned());
        args.push("--entry".into());
        args.push(request.entry_json_path.as_os_str().to_owned());
        if request.force {
            args.push("--force".into());
        }
        if request.dry_run {
            args.push("--dry-run".into());
        }
        args.push("--json".into());

        run_json_success(&executable, &args, DEFAULT_RELEASE_BIN, action)
    }

    fn unpublish(&self, request: &ReleaseUnpublishRequest) -> Result<Value> {
        let executable = resolve_bin(Some(&request.release_bin), DEFAULT_RELEASE_BIN)?;
        let action = "unpublish";
        let mut args: Vec<OsString> = Vec::new();
        push_release_config_arg(&mut args, request.release_config.as_deref());
        args.push("--target".into());
        args.push(request.target.as_str().into());
        args.push("unpublish".into());
        args.push("--id".into());
        args.push(request.id.as_str().into());
        if request.dry_run {
            args.push("--dry-run".into());
        }
        args.push("--json".into());

        run_json_success(&executable, &args, DEFAULT_RELEASE_BIN, action)
    }
}

/// Resolve a client executable, preferring a non-empty configured value.
fn resolve_bin(configured: Option<&str>, fallback: &str) -> Result<PathBuf> {
    let name = configured
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(fallback);
    resolve_executable_in_path(name)
        .ok_or_else(|| FwReleaseError::Runner(format!("executable not found in PATH: {name}")))
}

/// Append the optional `--registry <PATH>` prefix shared by `eucli-run` calls.
fn push_registry_arg(args: &mut Vec<OsString>, registry_override: Option<&Path>) {
    if let Some(registry) = registry_override {
        args.push("--registry".into());
        args.push(registry.as_os_str().to_owned());
    }
}

/// Append the optional `--config <PATH>` prefix shared by `eucli-release` calls.
fn push_release_config_arg(args: &mut Vec<OsString>, release_config: Option<&Path>) {
    if let Some(config) = release_config {
        args.push("--config".into());
        args.push(config.as_os_str().to_owned());
    }
}

/// Spawn `executable` with `args`, capturing both output streams.
fn run_tool(executable: &Path, args: &[OsString], label: &str, action: &str) -> Result<Output> {
    Command::new(executable)
        .args(args)
        .output()
        .map_err(|error| FwReleaseError::Runner(format!("启动 {label} {action} 失败：{error}")))
}

/// Spawn a tool expected to exit `0` and print a JSON document.
fn run_json_success(
    executable: &Path,
    args: &[OsString],
    label: &str,
    action: &str,
) -> Result<Value> {
    let output = run_tool(executable, args, label, action)?;
    if !output.status.success() {
        return Err(failed_output(label, action, &output));
    }
    parse_stdout_json(label, action, &output)
}

/// Render a failed subprocess into a runner error, surfacing both streams.
fn failed_output(label: &str, action: &str, output: &Output) -> FwReleaseError {
    let code = output
        .status
        .code()
        .map(|code| code.to_string())
        .unwrap_or_else(|| "terminated by signal".to_string());
    let mut message = format!("{label} {action} 执行失败（退出码 {code}）");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    if !stderr.is_empty() {
        message.push_str(&format!("；stderr: {stderr}"));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stdout = stdout.trim();
    if !stdout.is_empty() {
        message.push_str(&format!("；stdout: {stdout}"));
    }
    FwReleaseError::Runner(message)
}

/// Parse stdout as JSON, reporting empty or unparseable payloads.
fn parse_stdout_json(label: &str, action: &str, output: &Output) -> Result<Value> {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Err(FwReleaseError::Runner(format!(
            "{label} {action} 没有输出 JSON"
        )));
    }
    serde_json::from_str(trimmed).map_err(|error| {
        FwReleaseError::Runner(format!(
            "解析 {label} {action} 输出失败：{error}；stdout: {trimmed}"
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn path_text(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    fn read_log(path: &Path) -> Vec<String> {
        fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Write a mock CLI shim that logs each argument on its own line, prints
    /// `stdout_lines`, optionally one stderr line, and exits with `exit_code`.
    ///
    /// Windows gets a `.cmd` batch shim, other platforms an executable `.sh`
    /// script; both exercise the real subprocess path.
    #[cfg(windows)]
    fn write_shim(
        dir: &Path,
        name: &str,
        log: Option<&Path>,
        stdout_lines: &[String],
        stderr_line: Option<&str>,
        exit_code: u8,
    ) -> PathBuf {
        let path = dir.join(format!("{name}.cmd"));
        let mut lines: Vec<String> = vec!["@echo off".to_string()];
        if let Some(log) = log {
            lines.push(":collect".to_string());
            lines.push("if \"%~1\"==\"\" goto collected".to_string());
            lines.push(format!(">>\"{}\" echo %~1", log.display()));
            lines.push("shift".to_string());
            lines.push("goto collect".to_string());
            lines.push(":collected".to_string());
        }
        for line in stdout_lines {
            lines.push(format!("echo {line}"));
        }
        if let Some(line) = stderr_line {
            lines.push(format!(">&2 echo {line}"));
        }
        if exit_code != 0 {
            lines.push(format!("exit /b {exit_code}"));
        }
        fs::write(&path, lines.join("\r\n") + "\r\n").unwrap();
        path
    }

    /// See the Windows variant; Unix shims carry a shebang and are executable.
    #[cfg(unix)]
    fn write_shim(
        dir: &Path,
        name: &str,
        log: Option<&Path>,
        stdout_lines: &[String],
        stderr_line: Option<&str>,
        exit_code: u8,
    ) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let path = dir.join(format!("{name}.sh"));
        let mut lines: Vec<String> = vec!["#!/bin/sh".to_string()];
        if let Some(log) = log {
            lines.push(format!(
                "for arg in \"$@\"; do printf '%s\\n' \"$arg\" >> \"{}\"; done",
                log.display()
            ));
        }
        for line in stdout_lines {
            lines.push(format!("printf '%s\\n' '{line}'"));
        }
        if let Some(line) = stderr_line {
            lines.push(format!("printf '%s\\n' '{line}' >&2"));
        }
        if exit_code != 0 {
            lines.push(format!("exit {exit_code}"));
        }
        fs::write(&path, lines.join("\n") + "\n").unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).unwrap();
        path
    }

    #[test]
    fn resolve_bin_prefers_configured_value_and_reports_missing() {
        let dir = tempfile::tempdir().unwrap();
        let shim = write_shim(dir.path(), "configured-tool", None, &[], None, 0);
        assert_eq!(
            resolve_bin(Some(&path_text(&shim)), "ignored-fallback").unwrap(),
            shim
        );
        assert_eq!(
            resolve_bin(Some("   "), "ignored-fallback")
                .unwrap_err()
                .to_string(),
            "executable not found in PATH: ignored-fallback"
        );
        assert_eq!(
            resolve_bin(None, "fw-missing-tool-xyz")
                .unwrap_err()
                .to_string(),
            "executable not found in PATH: fw-missing-tool-xyz"
        );
    }

    #[test]
    fn run_client_resolves_app_dir_with_registry_override() {
        let dir = tempfile::tempdir().unwrap();
        let app_dir = dir.path().join("apps").join("ai-draw");
        fs::create_dir_all(&app_dir).unwrap();
        let log = dir.path().join("args.log");
        let bin = write_shim(
            dir.path(),
            "mock-run",
            Some(&log),
            &[path_text(&app_dir)],
            None,
            0,
        );
        let registry = dir.path().join("registry.json");
        let client = CliEucliRunClient::new(path_text(&bin));

        let resolved = client.resolve_app_dir("ai-draw", Some(&registry)).unwrap();
        assert_eq!(resolved, app_dir);
        assert_eq!(
            read_log(&log),
            vec![
                "--registry".to_string(),
                path_text(&registry),
                "path".to_string(),
                "ai-draw".to_string(),
            ]
        );
    }

    #[test]
    fn run_client_resolves_app_dir_without_registry() {
        let dir = tempfile::tempdir().unwrap();
        let app_dir = dir.path().join("ai-draw");
        fs::create_dir_all(&app_dir).unwrap();
        let log = dir.path().join("args.log");
        let bin = write_shim(
            dir.path(),
            "mock-run",
            Some(&log),
            &[format!("  {}  ", path_text(&app_dir))],
            None,
            0,
        );
        let client = CliEucliRunClient::new(path_text(&bin));

        assert_eq!(client.resolve_app_dir("ai-draw", None).unwrap(), app_dir);
        assert_eq!(
            read_log(&log),
            vec!["path".to_string(), "ai-draw".to_string()]
        );
    }

    #[test]
    fn run_client_rejects_failed_or_invalid_path_output() {
        let dir = tempfile::tempdir().unwrap();

        let missing = dir.path().join("missing-app");
        let bin = write_shim(
            dir.path(),
            "invalid-run",
            None,
            &[path_text(&missing)],
            None,
            0,
        );
        let client = CliEucliRunClient::new(path_text(&bin));
        let error = client
            .resolve_app_dir("ai-draw", None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("无效目录"), "{error}");

        let empty = write_shim(dir.path(), "empty-run", None, &[], None, 0);
        let client = CliEucliRunClient::new(path_text(&empty));
        let error = client
            .resolve_app_dir("ai-draw", None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("无效目录"), "{error}");

        let failing = write_shim(dir.path(), "failing-run", None, &[], Some("run-broke"), 2);
        let client = CliEucliRunClient::new(path_text(&failing));
        let error = client
            .resolve_app_dir("ai-draw", None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("退出码 2"), "{error}");
        assert!(error.contains("run-broke"), "{error}");
    }

    #[test]
    fn run_client_lists_apps_even_when_exit_code_is_one() {
        let dir = tempfile::tempdir().unwrap();
        let bin = write_shim(
            dir.path(),
            "mock-list",
            None,
            &[r#"[{"id":"ai-draw","path":"C:/apps/ai-draw"}]"#.to_string()],
            None,
            1,
        );
        let client = CliEucliRunClient::new(path_text(&bin));

        let value = client.list_apps_json(None).unwrap();
        assert_eq!(value[0]["id"], "ai-draw");
        assert_eq!(value[0]["path"], "C:/apps/ai-draw");
    }

    #[test]
    fn run_client_list_passes_registry_and_rejects_bad_payloads() {
        let dir = tempfile::tempdir().unwrap();

        let log = dir.path().join("list.args");
        let ok = write_shim(
            dir.path(),
            "ok-list",
            Some(&log),
            &["[]".to_string()],
            None,
            0,
        );
        let registry = dir.path().join("registry.json");
        let client = CliEucliRunClient::new(path_text(&ok));
        assert_eq!(
            client.list_apps_json(Some(&registry)).unwrap(),
            serde_json::json!([])
        );
        assert_eq!(
            read_log(&log),
            vec![
                "--registry".to_string(),
                path_text(&registry),
                "list".to_string(),
                "--json".to_string(),
            ]
        );

        let object = write_shim(
            dir.path(),
            "object-list",
            None,
            &[r#"{"repos":[]}"#.to_string()],
            None,
            1,
        );
        let client = CliEucliRunClient::new(path_text(&object));
        let error = client.list_apps_json(None).unwrap_err().to_string();
        assert!(error.contains("JSON 数组"), "{error}");

        let garbage = write_shim(
            dir.path(),
            "garbage-list",
            None,
            &["not-json".to_string()],
            None,
            0,
        );
        let client = CliEucliRunClient::new(path_text(&garbage));
        let error = client.list_apps_json(None).unwrap_err().to_string();
        assert!(error.contains("解析"), "{error}");

        let failing = write_shim(
            dir.path(),
            "failing-list",
            None,
            &["[]".to_string()],
            Some("registry-broke"),
            3,
        );
        let client = CliEucliRunClient::new(path_text(&failing));
        let error = client.list_apps_json(None).unwrap_err().to_string();
        assert!(error.contains("退出码 3"), "{error}");
        assert!(error.contains("registry-broke"), "{error}");
    }

    #[test]
    fn release_client_publish_propagates_every_flag() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("publish.args");
        let bin = write_shim(
            dir.path(),
            "mock-release",
            Some(&log),
            &[r#"{"ok":true,"action":"publish"}"#.to_string()],
            None,
            0,
        );
        let release_config = dir.path().join("eucli-release.toml");
        let asset = dir.path().join("ai-draw-0.1.9.zip");
        let entry = dir.path().join("entry.json");
        let request = ReleasePublishRequest {
            release_bin: path_text(&bin),
            release_config: Some(release_config.clone()),
            target: "fast-window".to_string(),
            id: "ai-draw".to_string(),
            version: "0.1.9".to_string(),
            asset: asset.clone(),
            entry_json_path: entry.clone(),
            force: true,
            dry_run: true,
        };

        let value = CliEucliReleaseClient::new().publish(&request).unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(
            read_log(&log),
            vec![
                "--config".to_string(),
                path_text(&release_config),
                "--target".to_string(),
                "fast-window".to_string(),
                "publish".to_string(),
                "--id".to_string(),
                "ai-draw".to_string(),
                "--version".to_string(),
                "0.1.9".to_string(),
                "--asset".to_string(),
                path_text(&asset),
                "--entry".to_string(),
                path_text(&entry),
                "--force".to_string(),
                "--dry-run".to_string(),
                "--json".to_string(),
            ]
        );
    }

    #[test]
    fn release_client_publish_omits_disabled_flags() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("publish.args");
        let bin = write_shim(
            dir.path(),
            "mock-release",
            Some(&log),
            &[r#"{"ok":true}"#.to_string()],
            None,
            0,
        );
        let asset = dir.path().join("ai-draw.zip");
        let entry = dir.path().join("entry.json");
        let request = ReleasePublishRequest {
            release_bin: path_text(&bin),
            release_config: None,
            target: "beta".to_string(),
            id: "ai-draw".to_string(),
            version: "1.0.0".to_string(),
            asset: asset.clone(),
            entry_json_path: entry.clone(),
            force: false,
            dry_run: false,
        };

        CliEucliReleaseClient::new().publish(&request).unwrap();
        let args = read_log(&log);
        assert_eq!(
            args,
            vec![
                "--target".to_string(),
                "beta".to_string(),
                "publish".to_string(),
                "--id".to_string(),
                "ai-draw".to_string(),
                "--version".to_string(),
                "1.0.0".to_string(),
                "--asset".to_string(),
                path_text(&asset),
                "--entry".to_string(),
                path_text(&entry),
                "--json".to_string(),
            ]
        );
        assert!(!args.iter().any(|arg| arg == "--config"));
        assert!(!args.iter().any(|arg| arg == "--force"));
        assert!(!args.iter().any(|arg| arg == "--dry-run"));
    }

    #[test]
    fn release_client_unpublish_propagates_flags() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("unpublish.args");
        let bin = write_shim(
            dir.path(),
            "mock-release",
            Some(&log),
            &[r#"{"ok":true,"action":"unpublish"}"#.to_string()],
            None,
            0,
        );
        let release_config = dir.path().join("eucli-release.toml");
        let request = ReleaseUnpublishRequest {
            release_bin: path_text(&bin),
            release_config: Some(release_config.clone()),
            target: "fast-window".to_string(),
            id: "ai-draw".to_string(),
            dry_run: true,
        };

        let value = CliEucliReleaseClient::new().unpublish(&request).unwrap();
        assert_eq!(value["action"], "unpublish");
        assert_eq!(
            read_log(&log),
            vec![
                "--config".to_string(),
                path_text(&release_config),
                "--target".to_string(),
                "fast-window".to_string(),
                "unpublish".to_string(),
                "--id".to_string(),
                "ai-draw".to_string(),
                "--dry-run".to_string(),
                "--json".to_string(),
            ]
        );
    }

    #[test]
    fn release_client_surfaces_failure_output() {
        let dir = tempfile::tempdir().unwrap();
        let bin = write_shim(
            dir.path(),
            "failing-release",
            None,
            &["release-stdout".to_string()],
            Some("release-stderr"),
            3,
        );
        let request = ReleasePublishRequest {
            release_bin: path_text(&bin),
            release_config: None,
            target: "fast-window".to_string(),
            id: "ai-draw".to_string(),
            version: "0.1.9".to_string(),
            asset: dir.path().join("ai-draw.zip"),
            entry_json_path: dir.path().join("entry.json"),
            force: false,
            dry_run: true,
        };

        let error = CliEucliReleaseClient::new()
            .publish(&request)
            .unwrap_err()
            .to_string();
        assert!(error.contains("退出码 3"), "{error}");
        assert!(error.contains("release-stderr"), "{error}");
        assert!(error.contains("release-stdout"), "{error}");
    }

    #[test]
    fn release_client_rejects_invalid_json() {
        let dir = tempfile::tempdir().unwrap();
        let bin = write_shim(
            dir.path(),
            "noisy-release",
            None,
            &["not-json".to_string()],
            None,
            0,
        );
        let request = ReleaseUnpublishRequest {
            release_bin: path_text(&bin),
            release_config: None,
            target: "fast-window".to_string(),
            id: "ai-draw".to_string(),
            dry_run: false,
        };

        let error = CliEucliReleaseClient::new()
            .unpublish(&request)
            .unwrap_err()
            .to_string();
        assert!(error.contains("解析"), "{error}");
    }

    #[test]
    fn missing_binaries_are_reported_for_both_clients() {
        let run_client = CliEucliRunClient::new("fw-missing-run-xyz");
        let run_error = run_client.resolve_app_dir("ai-draw", None).unwrap_err();
        assert_eq!(
            run_error.to_string(),
            "executable not found in PATH: fw-missing-run-xyz"
        );

        let request = ReleasePublishRequest {
            release_bin: "fw-missing-release-xyz".to_string(),
            release_config: None,
            target: "fast-window".to_string(),
            id: "ai-draw".to_string(),
            version: "0.1.9".to_string(),
            asset: PathBuf::from("ai-draw.zip"),
            entry_json_path: PathBuf::from("entry.json"),
            force: false,
            dry_run: false,
        };
        let release_error = CliEucliReleaseClient::new().publish(&request).unwrap_err();
        assert_eq!(
            release_error.to_string(),
            "executable not found in PATH: fw-missing-release-xyz"
        );
    }
}
