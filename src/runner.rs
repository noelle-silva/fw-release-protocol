//! Subprocess clients wrapping the delegated `eucli-run` and `eucli-release`
//! CLIs.
//!
//! Every call resolves its executable through the portable config value first
//! and then through `PATH` (including Windows `.exe` / `.cmd` / `.bat` shims),
//! capturing both output streams so failures stay actionable.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output, Stdio};

use serde_json::Value;

use crate::common::resolve_executable_in_path;
use crate::error::{FwReleaseError, Result};

/// Default `eucli-run` executable name used when the config leaves it unset.
const DEFAULT_RUN_BIN: &str = "eucli-run";

/// Default `eucli-release` executable name used when a request leaves it unset.
const DEFAULT_RELEASE_BIN: &str = "eucli-release";

/// FastWindow release protocol constants passed to stateless `eucli-release`.
const FW_TAG_TEMPLATE: &str = "v{id}-{version}";
const FW_INDEX_MODE: &str = "aggregate-array";
const FW_INDEX_ARRAY_FIELD: &str = "apps";
const FW_INDEX_ID_FIELD: &str = "id";
const FW_INDEX_VERSION_FIELD: &str = "version";
const FW_INDEX_SORT_BY: &str = "name";
const FW_INDEX_TIMESTAMP_FIELD: &str = "generatedAt";
const FW_INDEX_HISTORY_FIELD: &str = "versions";

/// A stateless `eucli-release publish` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleasePublishRequest {
    /// Resolved `eucli-release` executable.
    pub release_bin: String,
    /// Source GitHub repository (`owner/repo`) receiving the GitHub Release and asset.
    pub release_repo: String,
    /// Channel index GitHub repository (`owner/repo`).
    pub index_repo: String,
    /// Channel index branch name.
    pub index_branch: String,
    /// Aggregate catalog file path inside the index repository.
    pub index_file: String,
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

/// A stateless `eucli-release unpublish` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseUnpublishRequest {
    /// Resolved `eucli-release` executable.
    pub release_bin: String,
    /// Channel index GitHub repository (`owner/repo`).
    pub index_repo: String,
    /// Channel index branch name.
    pub index_branch: String,
    /// Aggregate catalog file path inside the index repository.
    pub index_file: String,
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

    /// Invoke `<eucli-run> [--registry <PATH>] actions <app_id> --json` and return the parsed JSON array.
    fn list_actions_json(&self, app_id: &str, registry_override: Option<&Path>) -> Result<Value>;

    /// Invoke `<eucli-run> [--registry <PATH>] run <app_id> <action> --json [-- <extra_args...>]`
    /// and return the parsed receipt JSON.
    fn run_action_json_with_args(
        &self,
        app_id: &str,
        action: &str,
        extra_args: &[String],
        registry_override: Option<&Path>,
    ) -> Result<Value>;

    /// Invoke `<eucli-run> [--registry <PATH>] run <app_id> <action> --json` and return the parsed receipt JSON.
    fn run_action_json(
        &self,
        app_id: &str,
        action: &str,
        registry_override: Option<&Path>,
    ) -> Result<Value>;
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

    fn list_actions_json(&self, app_id: &str, registry_override: Option<&Path>) -> Result<Value> {
        let executable = resolve_bin(Some(&self.bin_name), DEFAULT_RUN_BIN)?;
        let action = format!("actions {app_id} --json");
        let mut args: Vec<OsString> = Vec::new();
        push_registry_arg(&mut args, registry_override);
        args.push("actions".into());
        args.push(app_id.into());
        args.push("--json".into());

        let output = run_tool(&executable, &args, DEFAULT_RUN_BIN, &action)?;
        if !output.status.success() {
            return Err(failed_output(DEFAULT_RUN_BIN, &action, &output));
        }
        let value = parse_stdout_json(DEFAULT_RUN_BIN, &action, &output)?;
        if !value.is_array() {
            return Err(FwReleaseError::Runner(format!(
                "{DEFAULT_RUN_BIN} {action} 没有返回 JSON 数组：{value}"
            )));
        }
        Ok(value)
    }

    fn run_action_json_with_args(
        &self,
        app_id: &str,
        action: &str,
        extra_args: &[String],
        registry_override: Option<&Path>,
    ) -> Result<Value> {
        let executable = resolve_bin(Some(&self.bin_name), DEFAULT_RUN_BIN)?;
        let call = format!("run {app_id} {action}");
        let mut args: Vec<OsString> = Vec::new();
        push_registry_arg(&mut args, registry_override);
        args.push("run".into());
        args.push(app_id.into());
        args.push(action.into());
        args.push("--json".into());
        if !extra_args.is_empty() {
            args.push("--".into());
            args.extend(extra_args.iter().map(OsString::from));
        }

        let output = run_tool_streaming_stderr(&executable, &args, DEFAULT_RUN_BIN, &call)?;
        if !output.status.success() {
            return Err(streamed_failure(DEFAULT_RUN_BIN, &call, &output));
        }
        let receipt = parse_stdout_json(DEFAULT_RUN_BIN, &call, &output)?;
        let status = receipt.get("status").and_then(Value::as_str);
        if status != Some("succeeded") {
            let detail = receipt_error_field(&receipt)
                .map(str::to_string)
                .unwrap_or_else(|| receipt.to_string());
            return Err(FwReleaseError::Runner(format!(
                "{DEFAULT_RUN_BIN} {call} 回执状态为 {}：{detail}",
                status.unwrap_or("（缺失）")
            )));
        }
        Ok(receipt)
    }

    fn run_action_json(
        &self,
        app_id: &str,
        action: &str,
        registry_override: Option<&Path>,
    ) -> Result<Value> {
        self.run_action_json_with_args(app_id, action, &[], registry_override)
    }
}

/// Whether an `eucli-run actions --json` array declares `action_name`.
///
/// Entries are expected to look like `{"name": "...", "command": "..."}`;
/// anything else simply does not match.
pub fn has_action(actions_json: &Value, action_name: &str) -> bool {
    actions_json
        .as_array()
        .map(|items| {
            items
                .iter()
                .any(|item| item.get("name").and_then(Value::as_str) == Some(action_name))
        })
        .unwrap_or(false)
}

/// Read an optional trimmed string field under `receipt.data.artifact[field]`.
///
/// Missing, non-string and blank values all collapse to `None`.
pub fn extract_optional_artifact_field(receipt: &Value, field: &str) -> Option<String> {
    receipt
        .get("data")
        .and_then(|data| data.get("artifact"))
        .and_then(|artifact| artifact.get(field))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Extract the packaged artifact path from a `eucli-run run --json` receipt.
///
/// Relative paths resolve against `app_dir`, absolute paths are used verbatim
/// and the result must name an existing regular file.
pub fn extract_artifact_path(receipt: &Value, app_dir: &Path) -> Result<PathBuf> {
    let raw_path = receipt
        .get("data")
        .and_then(|data| data.get("artifact"))
        .and_then(|artifact| artifact.get("path"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .ok_or_else(|| {
            FwReleaseError::Runner(format!(
                "{DEFAULT_RUN_BIN} 回执缺少 data.artifact.path，无法定位打包产物"
            ))
        })?;
    let candidate = Path::new(raw_path);
    let resolved = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        app_dir.join(candidate)
    };
    if !resolved.is_file() {
        return Err(FwReleaseError::Runner(format!(
            "{DEFAULT_RUN_BIN} 回执中的打包产物不存在或不是文件：{}",
            resolved.display()
        )));
    }
    Ok(resolved)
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
        let mut args: Vec<OsString> = vec![
            "publish".into(),
            "--release-repo".into(),
            request.release_repo.as_str().into(),
            "--tag-template".into(),
            FW_TAG_TEMPLATE.into(),
            "--id".into(),
            request.id.as_str().into(),
            "--version".into(),
            request.version.as_str().into(),
            "--asset".into(),
            request.asset.as_os_str().to_owned(),
            "--entry".into(),
            request.entry_json_path.as_os_str().to_owned(),
        ];
        push_index_args(
            &mut args,
            &request.index_repo,
            &request.index_branch,
            &request.index_file,
        );
        args.push("--sort-by".into());
        args.push(FW_INDEX_SORT_BY.into());
        args.push("--timestamp-field".into());
        args.push(FW_INDEX_TIMESTAMP_FIELD.into());
        args.push("--require-existing-index".into());
        args.push("--history-field".into());
        args.push(FW_INDEX_HISTORY_FIELD.into());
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
        let mut args: Vec<OsString> = vec!["unpublish".into()];
        push_index_args(
            &mut args,
            &request.index_repo,
            &request.index_branch,
            &request.index_file,
        );
        args.push("--timestamp-field".into());
        args.push(FW_INDEX_TIMESTAMP_FIELD.into());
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

/// Append the FastWindow channel index protocol flags shared by `publish` and `unpublish`.
fn push_index_args(
    args: &mut Vec<OsString>,
    index_repo: &str,
    index_branch: &str,
    index_file: &str,
) {
    args.push("--index-repo".into());
    args.push(index_repo.into());
    args.push("--index-branch".into());
    args.push(index_branch.into());
    args.push("--index-mode".into());
    args.push(FW_INDEX_MODE.into());
    args.push("--index-file".into());
    args.push(index_file.into());
    args.push("--array-field".into());
    args.push(FW_INDEX_ARRAY_FIELD.into());
    args.push("--id-field".into());
    args.push(FW_INDEX_ID_FIELD.into());
    args.push("--version-field".into());
    args.push(FW_INDEX_VERSION_FIELD.into());
}

/// Execute a prepared command, retrying transient Unix `ETXTBSY` races when a
/// newly written script is executed concurrently with another thread's `fork`.
fn execute_command(command: &mut Command) -> std::io::Result<Output> {
    #[cfg(unix)]
    {
        const MAX_ATTEMPTS: usize = 5;
        for attempt in 1..=MAX_ATTEMPTS {
            match command.output() {
                Err(error)
                    if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                        && attempt < MAX_ATTEMPTS =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(5 * attempt as u64));
                }
                outcome => return outcome,
            }
        }
        unreachable!("retry loop always returns on the final attempt")
    }
    #[cfg(not(unix))]
    {
        command.output()
    }
}

/// Spawn `executable` with `args`, capturing both output streams.
fn run_tool(executable: &Path, args: &[OsString], label: &str, action: &str) -> Result<Output> {
    let mut command = Command::new(executable);
    command.args(args);
    execute_command(&mut command)
        .map_err(|error| FwReleaseError::Runner(format!("启动 {label} {action} 失败：{error}")))
}

/// Spawn `executable` with stdin closed, stdout captured and stderr inherited.
///
/// Long-running builds (`eucli-run run …`) emit their progress on stderr, so it
/// must reach the user live; only stdout (the JSON receipt) is captured.
fn run_tool_streaming_stderr(
    executable: &Path,
    args: &[OsString],
    label: &str,
    action: &str,
) -> Result<Output> {
    let mut command = Command::new(executable);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    execute_command(&mut command)
        .map_err(|error| FwReleaseError::Runner(format!("启动 {label} {action} 失败：{error}")))
}

/// Render a failed streamed subprocess into a runner error.
///
/// A parseable stdout receipt contributes its `error` summary; otherwise the
/// standard [`failed_output`] rendering (without a duplicated stderr, since it
/// was inherited) is used.
fn streamed_failure(label: &str, action: &str, output: &Output) -> FwReleaseError {
    let receipt_error = serde_json::from_slice::<Value>(&output.stdout)
        .ok()
        .and_then(|receipt| receipt_error_field(&receipt).map(str::to_string));
    match receipt_error {
        Some(detail) => FwReleaseError::Runner(format!(
            "{label} {action} 执行失败（{}）：{detail}",
            describe_exit_status(&output.status)
        )),
        None => failed_output(label, action, output),
    }
}

/// Human-readable exit status: numeric code or a signal termination note.
fn describe_exit_status(status: &ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("退出码 {code}"),
        None => "被信号终止".to_string(),
    }
}

/// Read the non-empty `error` string of a receipt, when one is present.
fn receipt_error_field(receipt: &Value) -> Option<&str> {
    receipt
        .get("error")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|error| !error.is_empty())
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
    fn run_client_executes_action_and_returns_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let artifact = dir.path().join("dist").join("ai-draw-0.1.9.zip");
        fs::create_dir_all(artifact.parent().unwrap()).unwrap();
        fs::write(&artifact, b"zip-bytes").unwrap();
        let log = dir.path().join("run.args");
        let receipt = serde_json::json!({
            "contractVersion": 1,
            "repo": "ai-draw",
            "action": "package",
            "status": "succeeded",
            "exitCode": 0,
            "error": "",
            "data": {
                "result": { "zipName": "ai-draw-0.1.9.zip" },
                "artifact": { "path": path_text(&artifact) }
            }
        });
        let bin = write_shim(
            dir.path(),
            "mock-run",
            Some(&log),
            &[receipt.to_string()],
            None,
            0,
        );
        let registry = dir.path().join("registry.json");
        let client = CliEucliRunClient::new(path_text(&bin));

        let returned = client
            .run_action_json("ai-draw", "package", Some(&registry))
            .unwrap();
        assert_eq!(returned["status"], "succeeded");
        assert_eq!(
            read_log(&log),
            vec![
                "--registry".to_string(),
                path_text(&registry),
                "run".to_string(),
                "ai-draw".to_string(),
                "package".to_string(),
                "--json".to_string(),
            ]
        );
        assert_eq!(
            extract_artifact_path(&returned, dir.path()).unwrap(),
            artifact
        );
    }

    #[test]
    fn run_client_rejects_nonzero_exit_and_unfinished_receipts() {
        let dir = tempfile::tempdir().unwrap();
        let failed_receipt = serde_json::json!({
            "status": "failed",
            "exitCode": 2,
            "error": "cargo build 失败：缺少依赖",
            "data": { "result": null, "artifact": {} }
        });

        let nonzero = write_shim(
            dir.path(),
            "nonzero-run",
            None,
            &[failed_receipt.to_string()],
            None,
            2,
        );
        let client = CliEucliRunClient::new(path_text(&nonzero));
        let error = client
            .run_action_json("ai-draw", "package", None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("退出码 2"), "{error}");
        assert!(error.contains("cargo build 失败：缺少依赖"), "{error}");

        let unfinished = write_shim(
            dir.path(),
            "unfinished-run",
            None,
            &[failed_receipt.to_string()],
            None,
            0,
        );
        let client = CliEucliRunClient::new(path_text(&unfinished));
        let error = client
            .run_action_json("ai-draw", "package", None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("回执状态为 failed"), "{error}");
        assert!(error.contains("cargo build 失败：缺少依赖"), "{error}");
    }

    #[test]
    fn run_client_lists_actions_and_rejects_bad_payloads() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("actions.args");
        let bin = write_shim(
            dir.path(),
            "mock-actions",
            Some(&log),
            &[r#"[{"name":"package","command":"npm run package"}]"#.to_string()],
            None,
            0,
        );
        let registry = dir.path().join("registry.json");
        let client = CliEucliRunClient::new(path_text(&bin));

        let actions = client
            .list_actions_json("ai-draw", Some(&registry))
            .unwrap();
        assert!(has_action(&actions, "package"));
        assert_eq!(
            read_log(&log),
            vec![
                "--registry".to_string(),
                path_text(&registry),
                "actions".to_string(),
                "ai-draw".to_string(),
                "--json".to_string(),
            ]
        );

        let object = write_shim(
            dir.path(),
            "object-actions",
            None,
            &[r#"{"actions":[]}"#.to_string()],
            None,
            0,
        );
        let client = CliEucliRunClient::new(path_text(&object));
        let error = client
            .list_actions_json("ai-draw", None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("JSON 数组"), "{error}");

        let failing = write_shim(
            dir.path(),
            "failing-actions",
            None,
            &["[]".to_string()],
            Some("actions-broke"),
            3,
        );
        let client = CliEucliRunClient::new(path_text(&failing));
        let error = client
            .list_actions_json("ai-draw", None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("退出码 3"), "{error}");
        assert!(error.contains("actions-broke"), "{error}");
    }

    #[test]
    fn run_client_passes_extra_args_after_double_dash() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("cleanup.args");
        let receipt = serde_json::json!({
            "status": "succeeded",
            "exitCode": 0,
            "error": "",
            "data": { "artifact": { "branch": "000-ephemeral/pkg-123" } }
        });
        let bin = write_shim(
            dir.path(),
            "mock-cleanup",
            Some(&log),
            &[receipt.to_string()],
            None,
            0,
        );
        let registry = dir.path().join("registry.json");
        let client = CliEucliRunClient::new(path_text(&bin));
        let extra_args = vec![
            "000-ephemeral/pkg-123".to_string(),
            "second-arg".to_string(),
        ];

        let returned = client
            .run_action_json_with_args("ai-draw", "package-cleanup", &extra_args, Some(&registry))
            .unwrap();
        assert_eq!(returned["status"], "succeeded");
        assert_eq!(
            read_log(&log),
            vec![
                "--registry".to_string(),
                path_text(&registry),
                "run".to_string(),
                "ai-draw".to_string(),
                "package-cleanup".to_string(),
                "--json".to_string(),
                "--".to_string(),
                "000-ephemeral/pkg-123".to_string(),
                "second-arg".to_string(),
            ]
        );
    }

    #[test]
    fn run_client_without_extra_args_omits_double_dash() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("cleanup.args");
        let receipt = serde_json::json!({ "status": "succeeded" });
        let bin = write_shim(
            dir.path(),
            "mock-cleanup",
            Some(&log),
            &[receipt.to_string()],
            None,
            0,
        );
        let client = CliEucliRunClient::new(path_text(&bin));

        client
            .run_action_json_with_args("ai-draw", "package-cleanup", &[], None)
            .unwrap();
        assert_eq!(
            read_log(&log),
            vec![
                "run".to_string(),
                "ai-draw".to_string(),
                "package-cleanup".to_string(),
                "--json".to_string(),
            ]
        );
    }

    #[test]
    fn has_action_matches_declared_names_only() {
        let actions = serde_json::json!([
            { "name": "package", "command": "npm run package" },
            { "name": "package-cleanup", "command": "node cleanup.js" }
        ]);
        assert!(has_action(&actions, "package"));
        assert!(has_action(&actions, "package-cleanup"));
        assert!(!has_action(&actions, "package-publish"));
        assert!(!has_action(&serde_json::json!([]), "package"));
        assert!(!has_action(
            &serde_json::json!([{ "command": "no-name" }]),
            "package"
        ));
        assert!(!has_action(
            &serde_json::json!({ "name": "package" }),
            "package"
        ));
        assert!(!has_action(&serde_json::json!([{ "name": 1 }]), "package"));
    }

    #[test]
    fn extract_optional_artifact_field_trims_and_filters_blanks() {
        let receipt = serde_json::json!({
            "data": { "artifact": { "branch": "  000-ephemeral/pkg-123  " } }
        });
        assert_eq!(
            extract_optional_artifact_field(&receipt, "branch").as_deref(),
            Some("000-ephemeral/pkg-123")
        );

        let blank = serde_json::json!({ "data": { "artifact": { "branch": "   " } } });
        assert_eq!(extract_optional_artifact_field(&blank, "branch"), None);

        let non_string = serde_json::json!({ "data": { "artifact": { "branch": 7 } } });
        assert_eq!(extract_optional_artifact_field(&non_string, "branch"), None);

        let absent = serde_json::json!({ "data": { "artifact": {} } });
        assert_eq!(extract_optional_artifact_field(&absent, "branch"), None);

        let no_data = serde_json::json!({ "status": "succeeded" });
        assert_eq!(extract_optional_artifact_field(&no_data, "branch"), None);
    }

    #[test]
    fn extract_artifact_path_accepts_absolute_and_relative_paths() {
        let dir = tempfile::tempdir().unwrap();
        let absolute = dir.path().join("artifacts").join("absolute.zip");
        fs::create_dir_all(absolute.parent().unwrap()).unwrap();
        fs::write(&absolute, b"absolute").unwrap();
        let relative = dir.path().join("dist").join("relative.zip");
        fs::create_dir_all(relative.parent().unwrap()).unwrap();
        fs::write(&relative, b"relative").unwrap();

        let absolute_receipt = serde_json::json!({
            "data": { "artifact": { "path": format!("  {}  ", path_text(&absolute)) } }
        });
        assert_eq!(
            extract_artifact_path(&absolute_receipt, dir.path()).unwrap(),
            absolute
        );

        let relative_receipt = serde_json::json!({
            "data": { "artifact": { "path": "dist/relative.zip" } }
        });
        assert_eq!(
            extract_artifact_path(&relative_receipt, dir.path()).unwrap(),
            relative
        );
    }

    #[test]
    fn extract_artifact_path_reports_missing_and_absent_files() {
        let dir = tempfile::tempdir().unwrap();

        let missing = serde_json::json!({ "data": { "artifact": {} } });
        let error = extract_artifact_path(&missing, dir.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("data.artifact.path"), "{error}");

        let blank = serde_json::json!({ "data": { "artifact": { "path": "   " } } });
        let error = extract_artifact_path(&blank, dir.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("data.artifact.path"), "{error}");

        let absent = serde_json::json!({
            "data": { "artifact": { "path": path_text(&dir.path().join("ghost.zip")) } }
        });
        let error = extract_artifact_path(&absent, dir.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("不存在或不是文件"), "{error}");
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
        let asset = dir.path().join("ai-draw-0.1.9.zip");
        let entry = dir.path().join("entry.json");
        let request = ReleasePublishRequest {
            release_bin: path_text(&bin),
            release_repo: "noelle-silva/ai-draw".to_string(),
            index_repo: "noelle-silva/fast-window-plugins-download".to_string(),
            index_branch: "main".to_string(),
            index_file: "catalog.json".to_string(),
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
                "publish".to_string(),
                "--release-repo".to_string(),
                "noelle-silva/ai-draw".to_string(),
                "--tag-template".to_string(),
                "v{id}-{version}".to_string(),
                "--id".to_string(),
                "ai-draw".to_string(),
                "--version".to_string(),
                "0.1.9".to_string(),
                "--asset".to_string(),
                path_text(&asset),
                "--entry".to_string(),
                path_text(&entry),
                "--index-repo".to_string(),
                "noelle-silva/fast-window-plugins-download".to_string(),
                "--index-branch".to_string(),
                "main".to_string(),
                "--index-mode".to_string(),
                "aggregate-array".to_string(),
                "--index-file".to_string(),
                "catalog.json".to_string(),
                "--array-field".to_string(),
                "apps".to_string(),
                "--id-field".to_string(),
                "id".to_string(),
                "--version-field".to_string(),
                "version".to_string(),
                "--sort-by".to_string(),
                "name".to_string(),
                "--timestamp-field".to_string(),
                "generatedAt".to_string(),
                "--require-existing-index".to_string(),
                "--history-field".to_string(),
                "versions".to_string(),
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
            release_repo: "acme/ai-draw".to_string(),
            index_repo: "acme/store-index".to_string(),
            index_branch: "beta".to_string(),
            index_file: "channels/beta.json".to_string(),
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
                "publish".to_string(),
                "--release-repo".to_string(),
                "acme/ai-draw".to_string(),
                "--tag-template".to_string(),
                "v{id}-{version}".to_string(),
                "--id".to_string(),
                "ai-draw".to_string(),
                "--version".to_string(),
                "1.0.0".to_string(),
                "--asset".to_string(),
                path_text(&asset),
                "--entry".to_string(),
                path_text(&entry),
                "--index-repo".to_string(),
                "acme/store-index".to_string(),
                "--index-branch".to_string(),
                "beta".to_string(),
                "--index-mode".to_string(),
                "aggregate-array".to_string(),
                "--index-file".to_string(),
                "channels/beta.json".to_string(),
                "--array-field".to_string(),
                "apps".to_string(),
                "--id-field".to_string(),
                "id".to_string(),
                "--version-field".to_string(),
                "version".to_string(),
                "--sort-by".to_string(),
                "name".to_string(),
                "--timestamp-field".to_string(),
                "generatedAt".to_string(),
                "--require-existing-index".to_string(),
                "--history-field".to_string(),
                "versions".to_string(),
                "--json".to_string(),
            ]
        );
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
        let request = ReleaseUnpublishRequest {
            release_bin: path_text(&bin),
            index_repo: "noelle-silva/fast-window-plugins-download".to_string(),
            index_branch: "main".to_string(),
            index_file: "catalog.json".to_string(),
            id: "ai-draw".to_string(),
            dry_run: true,
        };

        let value = CliEucliReleaseClient::new().unpublish(&request).unwrap();
        assert_eq!(value["action"], "unpublish");
        assert_eq!(
            read_log(&log),
            vec![
                "unpublish".to_string(),
                "--index-repo".to_string(),
                "noelle-silva/fast-window-plugins-download".to_string(),
                "--index-branch".to_string(),
                "main".to_string(),
                "--index-mode".to_string(),
                "aggregate-array".to_string(),
                "--index-file".to_string(),
                "catalog.json".to_string(),
                "--array-field".to_string(),
                "apps".to_string(),
                "--id-field".to_string(),
                "id".to_string(),
                "--version-field".to_string(),
                "version".to_string(),
                "--timestamp-field".to_string(),
                "generatedAt".to_string(),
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
            release_repo: "noelle-silva/ai-draw".to_string(),
            index_repo: "noelle-silva/fast-window-plugins-download".to_string(),
            index_branch: "main".to_string(),
            index_file: "catalog.json".to_string(),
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
            index_repo: "noelle-silva/fast-window-plugins-download".to_string(),
            index_branch: "main".to_string(),
            index_file: "catalog.json".to_string(),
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
            release_repo: "noelle-silva/ai-draw".to_string(),
            index_repo: "noelle-silva/fast-window-plugins-download".to_string(),
            index_branch: "main".to_string(),
            index_file: "catalog.json".to_string(),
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
