//! End-to-end tests driving the compiled `fw-release-protocol` binary.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{json, Value};

use fw_release_protocol::common::sha256_file_hex;
use fw_release_protocol::config::{save_config, FwConfig};
use fw_release_protocol::packager::{
    pack_store_package, pack_zip_dir, unpack_zip_safe, PackageForm,
};

const BIN: &str = env!("CARGO_BIN_EXE_fw-release-protocol");

// ---------------------------------------------------------------------------
// Process helpers
// ---------------------------------------------------------------------------

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

fn run_cli(config: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .arg("--config")
        .arg(config)
        .args(args)
        .output()
        .expect("运行 fw-release-protocol 失败")
}

fn stdout_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "命令意外失败（退出码 {:?}）\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        stdout_text(output),
        stderr_text(output)
    );
}

fn assert_exit_code(output: &Output, expected: i32) {
    assert_eq!(
        output.status.code(),
        Some(expected),
        "退出码不符合预期\nstdout:\n{}\nstderr:\n{}",
        stdout_text(output),
        stderr_text(output)
    );
}

fn parse_stdout_json(output: &Output) -> Value {
    let stdout = stdout_text(output);
    serde_json::from_str(stdout.trim())
        .unwrap_or_else(|error| panic!("stdout 不是合法 JSON：{error}\n{stdout}"))
}

fn read_lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("读取 {} 失败：{error}", path.display()))
        .lines()
        .map(str::to_string)
        .collect()
}

/// Read a mock log where every CLI invocation writes one argument per line and
/// terminates the call with a blank line.
fn read_calls(path: &Path) -> Vec<Vec<String>> {
    let mut calls = Vec::new();
    let mut current: Vec<String> = Vec::new();
    for line in read_lines(path) {
        if line.is_empty() {
            if !current.is_empty() {
                calls.push(std::mem::take(&mut current));
            }
        } else {
            current.push(line);
        }
    }
    if !current.is_empty() {
        calls.push(current);
    }
    calls
}

/// Shared append-only log both mock CLIs write one line per invocation to, so
/// tests can assert cross-tool ordering.
const CALL_TIMELINE: &str = "calls.timeline";

fn timeline_log(dir: &Path) -> PathBuf {
    dir.join(CALL_TIMELINE)
}

fn write_config(dir: &Path, release_bin: Option<&Path>, run_bin: Option<&Path>) -> PathBuf {
    let path = dir.join("config.toml");
    let config = FwConfig {
        eucli_release_bin: release_bin.map(text),
        eucli_run_bin: run_bin.map(text),
        ..FwConfig::default()
    };
    save_config(&path, &config).unwrap();
    path
}

fn init_git_origin(repo_dir: &Path, origin_url: &str) {
    let init = Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .arg("init")
        .output()
        .expect("git init 失败");
    assert!(
        init.status.success(),
        "git init 失败：{}",
        stderr_text(&init)
    );
    let remote = Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .args(["remote", "add", "origin", origin_url])
        .output()
        .expect("git remote add origin 失败");
    assert!(
        remote.status.success(),
        "git remote add origin 失败：{}",
        stderr_text(&remote)
    );
}

struct PublishArgsSpec<'a> {
    release_repo: &'a str,
    asset: &'a Path,
    entry: &'a str,
    index_repo: &'a str,
    index_branch: &'a str,
    index_file: &'a str,
    force: bool,
    dry_run: bool,
}

fn expected_publish_args(spec: &PublishArgsSpec<'_>) -> Vec<String> {
    let mut args = vec![
        "publish".to_string(),
        "--release-repo".to_string(),
        spec.release_repo.to_string(),
        "--tag-template".to_string(),
        "v{id}-{version}".to_string(),
        "--id".to_string(),
        "ai-draw".to_string(),
        "--version".to_string(),
        "0.1.9".to_string(),
        "--asset".to_string(),
        text(spec.asset),
        "--entry".to_string(),
        spec.entry.to_string(),
        "--index-repo".to_string(),
        spec.index_repo.to_string(),
        "--index-branch".to_string(),
        spec.index_branch.to_string(),
        "--index-mode".to_string(),
        "aggregate-array".to_string(),
        "--index-file".to_string(),
        spec.index_file.to_string(),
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
    ];
    if spec.force {
        args.push("--force".to_string());
    }
    if spec.dry_run {
        args.push("--dry-run".to_string());
    }
    args.push("--json".to_string());
    args
}

/// Snapshot every path under `root`: directories contribute their path,
/// regular files additionally contribute their modification time. Windows
/// updates directory mtimes lazily (flushed only when the OS gets to it), so
/// directory timestamps cannot witness "untouched"; file timestamps can.
fn snapshot_tree(root: &Path) -> Vec<(PathBuf, bool, Option<std::time::SystemTime>)> {
    let mut snapshot = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(current) = pending.pop() {
        let entries = fs::read_dir(&current)
            .unwrap_or_else(|error| panic!("读取目录失败 {}：{error}", current.display()));
        for entry in entries {
            let entry = entry.unwrap();
            let path = entry.path();
            let file_type = entry.file_type().unwrap();
            let is_file = file_type.is_file();
            let modified = if file_type.is_dir() {
                pending.push(path.clone());
                None
            } else {
                entry.metadata().unwrap().modified().ok()
            };
            snapshot.push((path, is_file, modified));
        }
    }
    snapshot.sort_by(|left, right| left.0.cmp(&right.0));
    snapshot
}

fn assert_tree_unchanged(root: &Path, before: &[(PathBuf, bool, Option<std::time::SystemTime>)]) {
    assert_eq!(
        &snapshot_tree(root),
        before,
        "目录在执行期间被改动：{}",
        root.display()
    );
}

// ---------------------------------------------------------------------------
// Mock CLI shims
// ---------------------------------------------------------------------------

/// Write a mock CLI that logs every argument, prints `stdout_lines` and exits
/// with `exit_code`. Windows uses a `.cmd` batch shim, Unix an executable `.sh`.
#[cfg(windows)]
fn write_stdout_shim(
    dir: &Path,
    name: &str,
    log: Option<&Path>,
    stdout_lines: &[String],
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
    if exit_code != 0 {
        lines.push(format!("exit /b {exit_code}"));
    }
    fs::write(&path, lines.join("\r\n") + "\r\n").unwrap();
    path
}

#[cfg(unix)]
fn write_stdout_shim(
    dir: &Path,
    name: &str,
    log: Option<&Path>,
    stdout_lines: &[String],
    exit_code: u8,
) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let path = dir.join(format!("{name}.sh"));
    let mut content = String::from("#!/bin/sh\n");
    if let Some(log) = log {
        content.push_str(&format!(
            "for argument in \"$@\"; do printf '%s\\n' \"$argument\" >> \"{}\"; done\n",
            log.display()
        ));
    }
    for line in stdout_lines {
        content.push_str(&format!("printf '%s\\n' '{line}'\n"));
    }
    if exit_code != 0 {
        content.push_str(&format!("exit {exit_code}\n"));
    }
    fs::write(&path, content).unwrap();
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).unwrap();
    path
}

/// Action name the mock `eucli-run` uses for the `--build` action.
const BUILD_ACTION: &str = "package";

/// Action name the mock `eucli-run` declares for the publish cleanup hook.
const CLEANUP_ACTION: &str = "package-cleanup";

/// Write a mock `eucli-release` that logs its arguments, snapshots the file
/// passed to `--entry` while it is still alive, records the call on the shared
/// timeline and exits with `exit_code` (0 = success, printing `{"ok":true}`).
///
/// Returns `(shim, argument_log, entry_snapshot)`.
#[cfg(windows)]
fn write_release_shim(dir: &Path, exit_code: u8) -> (PathBuf, PathBuf, PathBuf) {
    let shim = dir.join("mock-eucli-release.cmd");
    let log = dir.join("release.args");
    let capture = dir.join("release-entry.json");
    let timeline = timeline_log(dir);
    let content = format!(
        concat!(
            "@echo off\r\n",
            "setlocal\r\n",
            "set \"ENTRY=\"\r\n",
            "set \"MODE=\"\r\n",
            ":collect\r\n",
            "if \"%~1\"==\"\" goto collected\r\n",
            ">>\"{log}\" echo %~1\r\n",
            "if \"%~1\"==\"--entry\" set \"ENTRY=%~2\"\r\n",
            "if \"%MODE%\"==\"\" if \"%~1\"==\"publish\" set \"MODE=publish\"\r\n",
            "if \"%MODE%\"==\"\" if \"%~1\"==\"unpublish\" set \"MODE=unpublish\"\r\n",
            "shift\r\n",
            "goto collect\r\n",
            ":collected\r\n",
            "if defined ENTRY copy /y \"%ENTRY%\" \"{capture}\" >nul\r\n",
            ">>\"{timeline}\" echo release:%MODE%\r\n",
            "if {exit_code} neq 0 goto failed\r\n",
            "echo {{\"ok\":true}}\r\n",
            "exit /b 0\r\n",
            ":failed\r\n",
            "echo {{\"ok\":false,\"error\":\"release-upload-broke\"}}\r\n",
            "exit /b {exit_code}\r\n",
        ),
        log = log.display(),
        capture = capture.display(),
        timeline = timeline.display(),
        exit_code = exit_code,
    );
    fs::write(&shim, content).unwrap();
    (shim, log, capture)
}

#[cfg(unix)]
fn write_release_shim(dir: &Path, exit_code: u8) -> (PathBuf, PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;

    let shim = dir.join("mock-eucli-release.sh");
    let log = dir.join("release.args");
    let capture = dir.join("release-entry.json");
    let timeline = timeline_log(dir);
    let content = format!(
        concat!(
            "#!/bin/sh\n",
            "entry=\"\"\n",
            "previous=\"\"\n",
            "mode=\"\"\n",
            "for argument in \"$@\"; do\n",
            "  printf '%s\\n' \"$argument\" >> \"{log}\"\n",
            "  if [ \"$previous\" = \"--entry\" ]; then entry=\"$argument\"; fi\n",
            "  if [ -z \"$mode\" ]; then\n",
            "    case \"$argument\" in\n",
            "      publish) mode=publish ;;\n",
            "      unpublish) mode=unpublish ;;\n",
            "    esac\n",
            "  fi\n",
            "  previous=\"$argument\"\n",
            "done\n",
            "if [ -n \"$entry\" ]; then cp \"$entry\" \"{capture}\"; fi\n",
            "printf 'release:%s\\n' \"$mode\" >> \"{timeline}\"\n",
            "if [ {exit_code} -ne 0 ]; then\n",
            "  printf '%s\\n' '{{\"ok\":false,\"error\":\"release-upload-broke\"}}'\n",
            "  exit {exit_code}\n",
            "fi\n",
            "printf '%s\\n' '{{\"ok\":true}}'\n",
        ),
        log = log.display(),
        capture = capture.display(),
        timeline = timeline.display(),
        exit_code = exit_code,
    );
    fs::write(&shim, content).unwrap();
    let mut permissions = fs::metadata(&shim).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&shim, permissions).unwrap();
    (shim, log, capture)
}

/// Configuration of the mock `eucli-run` shim.
struct RunShimSpec<'a> {
    /// Directory printed by `path <id>`.
    app_dir: &'a Path,
    /// Raw build ZIP copied to `artifact_path` by the build action.
    template_zip: &'a Path,
    /// Where the mock build action writes its output.
    artifact_path: &'a Path,
    /// Optional `data.artifact.branch` included in the build receipt.
    branch: Option<&'a str>,
    /// Action names declared by `actions <id> --json`.
    declared_actions: &'a [&'a str],
    /// Exit code the cleanup action returns (0 = success).
    cleanup_exit_code: u8,
}

/// Write a mock `eucli-run` that answers every delegated call shape:
///
/// * `path <id>` prints `spec.app_dir`;
/// * `actions <id> --json` prints the declared action array;
/// * `run <id> <package> --json` copies `spec.template_zip` to
///   `spec.artifact_path` (simulating a build writing its output now) and
///   prints a success receipt carrying the optional branch;
/// * `run <id> <cleanup> --json ...` exits with `spec.cleanup_exit_code`.
///
/// Every argument is logged, one per line, to `<dir>/build-run.args` with a
/// blank line terminating each call; each call also lands on the shared
/// cross-tool timeline.
#[cfg(windows)]
fn write_run_shim(dir: &Path, spec: &RunShimSpec<'_>) -> (PathBuf, PathBuf) {
    let shim = dir.join("mock-eucli-run-build.cmd");
    let log = dir.join("build-run.args");
    let timeline = timeline_log(dir);
    let artifact_dir = spec.artifact_path.parent().unwrap();
    let receipt = receipt_json(spec.artifact_path, spec.branch);
    let actions = actions_json(spec.declared_actions);
    let content = format!(
        concat!(
            "@echo off\r\n",
            "setlocal\r\n",
            "set \"MODE=\"\r\n",
            "set \"RUN_TOKENS=0\"\r\n",
            "set \"RUN_ACTION=\"\r\n",
            ":loop\r\n",
            "if \"%~1\"==\"\" goto dispatch\r\n",
            ">>\"{log}\" echo %~1\r\n",
            "if \"%MODE%\"==\"\" if \"%~1\"==\"path\" set \"MODE=path\"\r\n",
            "if \"%MODE%\"==\"\" if \"%~1\"==\"run\" set \"MODE=run\"\r\n",
            "if \"%MODE%\"==\"\" if \"%~1\"==\"actions\" set \"MODE=actions\"\r\n",
            "if \"%MODE%\"==\"run\" set /a RUN_TOKENS+=1\r\n",
            "if \"%MODE%\"==\"run\" if \"%RUN_TOKENS%\"==\"3\" set \"RUN_ACTION=%~1\"\r\n",
            "shift\r\n",
            "goto loop\r\n",
            ":dispatch\r\n",
            ">>\"{log}\" echo.\r\n",
            "if \"%MODE%\"==\"path\" goto do_path\r\n",
            "if \"%MODE%\"==\"run\" goto do_run\r\n",
            "if \"%MODE%\"==\"actions\" goto do_actions\r\n",
            "exit /b 1\r\n",
            ":do_path\r\n",
            ">>\"{timeline}\" echo run:path\r\n",
            "echo {app_dir}\r\n",
            "exit /b 0\r\n",
            ":do_actions\r\n",
            ">>\"{timeline}\" echo run:actions\r\n",
            "echo {actions}\r\n",
            "exit /b 0\r\n",
            ":do_run\r\n",
            ">>\"{timeline}\" echo run:run:%RUN_ACTION%\r\n",
            "if \"%RUN_ACTION%\"==\"{build_action}\" goto do_build\r\n",
            "if \"%RUN_ACTION%\"==\"{cleanup_action}\" goto do_cleanup\r\n",
            "echo {{\"status\":\"succeeded\",\"exitCode\":0,\"error\":\"\"}}\r\n",
            "exit /b 0\r\n",
            ":do_build\r\n",
            "if not exist \"{artifact_dir}\" mkdir \"{artifact_dir}\"\r\n",
            "copy /y \"{template}\" \"{artifact}\" >nul\r\n",
            "echo {receipt}\r\n",
            "exit /b 0\r\n",
            ":do_cleanup\r\n",
            "if {cleanup_exit}==0 goto do_cleanup_ok\r\n",
            "echo {{\"status\":\"failed\",\"exitCode\":{cleanup_exit},\"error\":\"cleanup-broke\"}}\r\n",
            "exit /b {cleanup_exit}\r\n",
            ":do_cleanup_ok\r\n",
            "echo {{\"status\":\"succeeded\",\"exitCode\":0,\"error\":\"\"}}\r\n",
            "exit /b 0\r\n",
        ),
        log = log.display(),
        timeline = timeline.display(),
        app_dir = spec.app_dir.display(),
        actions = actions,
        build_action = BUILD_ACTION,
        cleanup_action = CLEANUP_ACTION,
        artifact_dir = artifact_dir.display(),
        template = spec.template_zip.display(),
        artifact = spec.artifact_path.display(),
        receipt = receipt,
        cleanup_exit = spec.cleanup_exit_code,
    );
    fs::write(&shim, content).unwrap();
    (shim, log)
}

#[cfg(unix)]
fn write_run_shim(dir: &Path, spec: &RunShimSpec<'_>) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;

    let shim = dir.join("mock-eucli-run-build.sh");
    let log = dir.join("build-run.args");
    let timeline = timeline_log(dir);
    let artifact_dir = spec.artifact_path.parent().unwrap();
    let receipt = receipt_json(spec.artifact_path, spec.branch);
    let actions = actions_json(spec.declared_actions);
    let content = format!(
        concat!(
            "#!/bin/sh\n",
            "mode=\"\"\n",
            "run_tokens=0\n",
            "run_action=\"\"\n",
            "for argument in \"$@\"; do\n",
            "  printf '%s\\n' \"$argument\" >> \"{log}\"\n",
            "  if [ -z \"$mode\" ]; then\n",
            "    case \"$argument\" in\n",
            "      path) mode=path ;;\n",
            "      run) mode=run; run_tokens=1 ;;\n",
            "      actions) mode=actions ;;\n",
            "    esac\n",
            "  elif [ \"$mode\" = \"run\" ]; then\n",
            "    run_tokens=$((run_tokens + 1))\n",
            "    if [ \"$run_tokens\" -eq 3 ]; then run_action=\"$argument\"; fi\n",
            "  fi\n",
            "done\n",
            "printf '\\n' >> \"{log}\"\n",
            "case \"$mode\" in\n",
            "  path)\n",
            "    printf '%s\\n' 'run:path' >> \"{timeline}\"\n",
            "    printf '%s\\n' '{app_dir}'\n",
            "    ;;\n",
            "  actions)\n",
            "    printf '%s\\n' 'run:actions' >> \"{timeline}\"\n",
            "    printf '%s\\n' '{actions}'\n",
            "    ;;\n",
            "  run)\n",
            "    printf 'run:run:%s\\n' \"$run_action\" >> \"{timeline}\"\n",
            "    case \"$run_action\" in\n",
            "      {build_action})\n",
            "        mkdir -p '{artifact_dir}'\n",
            "        cp '{template}' '{artifact}'\n",
            "        printf '%s\\n' '{receipt}'\n",
            "        ;;\n",
            "      {cleanup_action})\n",
            "        if [ {cleanup_exit} -ne 0 ]; then\n",
            "          printf '%s\\n' '{{\"status\":\"failed\",\"exitCode\":{cleanup_exit},\"error\":\"cleanup-broke\"}}'\n",
            "          exit {cleanup_exit}\n",
            "        fi\n",
            "        printf '%s\\n' '{{\"status\":\"succeeded\",\"exitCode\":0,\"error\":\"\"}}'\n",
            "        ;;\n",
            "      *)\n",
            "        printf '%s\\n' '{{\"status\":\"succeeded\",\"exitCode\":0,\"error\":\"\"}}'\n",
            "        ;;\n",
            "    esac\n",
            "    ;;\n",
            "  *) exit 1 ;;\n",
            "esac\n",
        ),
        log = log.display(),
        timeline = timeline.display(),
        app_dir = spec.app_dir.display(),
        actions = actions,
        build_action = BUILD_ACTION,
        cleanup_action = CLEANUP_ACTION,
        artifact_dir = artifact_dir.display(),
        template = spec.template_zip.display(),
        artifact = spec.artifact_path.display(),
        receipt = receipt,
        cleanup_exit = spec.cleanup_exit_code,
    );
    fs::write(&shim, content).unwrap();
    let mut permissions = fs::metadata(&shim).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&shim, permissions).unwrap();
    (shim, log)
}

/// A standard `eucli-run run --json` success receipt naming `artifact_path`
/// with an optional `data.artifact.branch`.
fn receipt_json(artifact_path: &Path, branch: Option<&str>) -> String {
    // Forward slashes keep the JSON free of escapes on every platform; both
    // Windows and Unix accept them in paths.
    let artifact = text(artifact_path).replace('\\', "/");
    let mut artifact_json = json!({ "path": artifact });
    if let Some(branch) = branch {
        artifact_json["branch"] = json!(branch);
    }
    json!({
        "contractVersion": 1,
        "repo": "ai-draw",
        "action": BUILD_ACTION,
        "status": "succeeded",
        "exitCode": 0,
        "error": "",
        "data": {
            "result": { "zipName": "ai-draw-0.1.9.zip" },
            "artifact": artifact_json
        }
    })
    .to_string()
}

/// The `actions <id> --json` payload declaring `names`.
fn actions_json(names: &[&str]) -> String {
    let actions: Vec<Value> = names
        .iter()
        .map(|name| json!({ "name": name, "command": format!("run-{name}") }))
        .collect();
    Value::Array(actions).to_string()
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn app_manifest() -> Value {
    json!({
        "type": "desktop-app",
        "id": "ai-draw",
        "name": "AI Draw",
        "description": "画画",
        "versionSource": "release.json",
        "package": {
            "windowsExecutable": "bin/ai-draw.exe",
            "icon": "assets/icon.svg"
        },
        "commands": [{ "id": "open", "title": "打开" }]
    })
}

/// Create `<root>/ai-draw` plus a raw build ZIP containing the Windows entry.
struct AppFixture {
    app_dir: PathBuf,
    raw_zip: PathBuf,
}

fn create_app_fixture(root: &Path) -> AppFixture {
    let app_dir = root.join("ai-draw");
    let protocol_dir = app_dir.join(".fast-window-dev-protocol");
    fs::create_dir_all(&protocol_dir).unwrap();
    fs::create_dir_all(app_dir.join("assets")).unwrap();
    fs::write(app_dir.join("release.json"), r#"{ "version": "0.1.9" }"#).unwrap();
    fs::write(
        app_dir.join("assets").join("icon.svg"),
        br#"<svg xmlns="http://www.w3.org/2000/svg"></svg>"#,
    )
    .unwrap();
    fs::write(
        protocol_dir.join("fw-app.json"),
        serde_json::to_string_pretty(&app_manifest()).unwrap(),
    )
    .unwrap();
    init_git_origin(&app_dir, "https://github.com/noelle-silva/ai-draw.git");

    let raw_source = root.join("raw-source");
    fs::create_dir_all(raw_source.join("bin")).unwrap();
    fs::write(
        raw_source.join("bin").join("ai-draw.exe"),
        b"fake-windows-exe",
    )
    .unwrap();
    fs::write(raw_source.join("index.html"), b"<html></html>").unwrap();
    let artifacts = root.join("artifacts");
    fs::create_dir_all(&artifacts).unwrap();
    let raw_zip = artifacts.join("ai-draw-0.1.9.zip");
    pack_zip_dir(&raw_source, &raw_zip).unwrap();

    AppFixture { app_dir, raw_zip }
}

fn build_store_zip(fixture: &AppFixture, out_dir: &Path) -> PathBuf {
    pack_store_package(
        &fixture.app_dir,
        &fixture.raw_zip,
        PackageForm::Archive,
        out_dir,
    )
    .unwrap()
    .path
}

/// Wire a `publish --build` cleanup scenario: a mock `eucli-run` declaring
/// `declared_actions` (with an optional build-receipt branch and a configurable
/// cleanup exit code) plus a mock `eucli-release` with `release_exit_code`.
///
/// Returns `(config, run_log, release_args)`.
fn write_cleanup_scenario(
    dir: &Path,
    fixture: &AppFixture,
    branch: Option<&str>,
    declared_actions: &[&str],
    release_exit_code: u8,
    cleanup_exit_code: u8,
) -> (PathBuf, PathBuf, PathBuf) {
    let build_artifact = dir.join("build-out").join("ai-draw-0.1.9.zip");
    let (run_shim, run_log) = write_run_shim(
        dir,
        &RunShimSpec {
            app_dir: &fixture.app_dir,
            template_zip: &fixture.raw_zip,
            artifact_path: &build_artifact,
            branch,
            declared_actions,
            cleanup_exit_code,
        },
    );
    let (release_shim, release_args, _entry_snapshot) = write_release_shim(dir, release_exit_code);
    let config = write_config(&dir.join("cfg"), Some(&release_shim), Some(&run_shim));
    (config, run_log, release_args)
}

/// A store package whose payload deliberately lacks the Windows executable.
fn build_broken_store_zip(root: &Path, app_dir: &Path) -> PathBuf {
    let source = root.join("broken-raw-source");
    fs::create_dir_all(source.join("bin")).unwrap();
    fs::write(source.join("index.html"), b"<html></html>").unwrap();
    let raw_zip = root.join("broken-raw.zip");
    pack_zip_dir(&source, &raw_zip).unwrap();
    pack_store_package(
        app_dir,
        &raw_zip,
        PackageForm::Archive,
        &root.join("broken-store"),
    )
    .unwrap()
    .path
}

fn catalog_document(sha256: &str) -> Value {
    json!({
        "catalogVersion": 2,
        "apps": [{
            "type": "desktop-app",
            "id": "ai-draw",
            "name": "AI Draw",
            "description": "画画",
            "version": "0.1.9",
            "icon": { "type": "data", "dataUrl": "data:image/svg+xml;base64,AA==" },
            "platforms": {
                "windows": {
                    "downloadUrl": "https://example.com/ai-draw-0.1.9.zip",
                    "sha256": sha256,
                    "sizeBytes": 123
                }
            },
            "commands": []
        }],
        "plugins": []
    })
}

/// Create a Node/Tauri application whose frontend package installs `installed`.
fn create_dependency_app(
    root: &Path,
    name: &str,
    declared_range: &str,
    installed: &str,
    crate_version: &str,
) -> PathBuf {
    let app_dir = root.join("apps").join(name);
    fs::create_dir_all(app_dir.join("src-tauri")).unwrap();
    fs::write(
        app_dir.join("package.json"),
        serde_json::to_string_pretty(&json!({
            "name": name,
            "dependencies": { "@tauri-apps/api": declared_range }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        app_dir.join("src-tauri").join("Cargo.lock"),
        format!("[[package]]\nname = \"tauri\"\nversion = \"{crate_version}\"\n"),
    )
    .unwrap();
    let installed_dir = app_dir.join("node_modules").join("@tauri-apps").join("api");
    fs::create_dir_all(&installed_dir).unwrap();
    fs::write(
        installed_dir.join("package.json"),
        serde_json::to_string_pretty(&json!({
            "name": "@tauri-apps/api",
            "version": installed
        }))
        .unwrap(),
    )
    .unwrap();
    app_dir
}

// ---------------------------------------------------------------------------
// config
// ---------------------------------------------------------------------------

#[test]
fn portable_config_is_created_next_to_the_copied_binary() {
    let dir = tempfile::tempdir().unwrap();
    let copied = dir.path().join(Path::new(BIN).file_name().unwrap());
    fs::copy(BIN, &copied).unwrap();

    let set = Command::new(&copied)
        .args([
            "config",
            "set",
            "--index-repo",
            "acme-org/store-index",
            "--index-branch",
            "staging",
            "--index-file",
            "channels/staging.json",
            "--eucli-release-bin",
            "release-shim",
            "--eucli-run-bin",
            "run-shim",
        ])
        .output()
        .unwrap();
    assert_success(&set);

    let config_path = dir.path().join("config.toml");
    assert!(
        config_path.is_file(),
        "config.toml 应创建在可执行文件同目录"
    );
    let expected_config_path = text(&config_path);

    let show = Command::new(&copied)
        .args(["config", "show", "--json"])
        .output()
        .unwrap();
    assert_success(&show);
    let shown = parse_stdout_json(&show);
    assert_eq!(
        shown["configPath"].as_str(),
        Some(expected_config_path.as_str())
    );
    assert_eq!(shown["config"]["index_repo"], json!("acme-org/store-index"));
    assert_eq!(shown["config"]["index_branch"], json!("staging"));
    assert_eq!(
        shown["config"]["index_file"],
        json!("channels/staging.json")
    );
    assert_eq!(shown["config"]["eucli_release_bin"], json!("release-shim"));
    assert_eq!(shown["config"]["eucli_run_bin"], json!("run-shim"));

    let show_text = Command::new(&copied)
        .args(["config", "show"])
        .output()
        .unwrap();
    assert_success(&show_text);
    let text_out = stdout_text(&show_text);
    assert!(
        text_out.contains("index_repo：acme-org/store-index"),
        "{text_out}"
    );
    assert!(text_out.contains("index_branch：staging"), "{text_out}");
    assert!(
        text_out.contains("index_file：channels/staging.json"),
        "{text_out}"
    );

    // An empty value clears an optional bin override; other fields survive.
    let clear = Command::new(&copied)
        .args(["config", "set", "--eucli-run-bin", ""])
        .output()
        .unwrap();
    assert_success(&clear);
    let show = Command::new(&copied)
        .args(["config", "show", "--json"])
        .output()
        .unwrap();
    assert_success(&show);
    let shown = parse_stdout_json(&show);
    assert_eq!(shown["config"]["eucli_run_bin"], Value::Null);
    assert_eq!(shown["config"]["index_repo"], json!("acme-org/store-index"));
    assert_eq!(shown["config"]["index_branch"], json!("staging"));
    assert_eq!(
        shown["config"]["index_file"],
        json!("channels/staging.json")
    );
    assert_eq!(shown["config"]["eucli_release_bin"], json!("release-shim"));
}

// ---------------------------------------------------------------------------
// pack / verify
// ---------------------------------------------------------------------------

#[test]
fn pack_produces_archive_and_exploded_store_packages() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(&dir.path().join("cfg"), None, None);
    let fixture = create_app_fixture(dir.path());
    let app_dir = text(&fixture.app_dir);
    let raw_zip = text(&fixture.raw_zip);

    let archive_out = dir.path().join("packed");
    let archive_out_text = text(&archive_out);
    let archive = run_cli(
        &config,
        &[
            "pack",
            "--app-dir",
            &app_dir,
            "--input",
            &raw_zip,
            "--out-dir",
            &archive_out_text,
            "--json",
        ],
    );
    assert_success(&archive);
    let packed = parse_stdout_json(&archive);
    assert_eq!(packed["name"], json!("ai-draw-0.1.9.zip"));
    let store_zip = PathBuf::from(packed["path"].as_str().unwrap());
    assert!(store_zip.is_file());
    assert_eq!(
        store_zip.file_name().unwrap().to_string_lossy(),
        "ai-draw-0.1.9.zip"
    );
    let sha256 = packed["sha256"].as_str().unwrap().to_string();
    assert_eq!(sha256.len(), 64);
    assert_eq!(
        packed["sizeBytes"].as_u64().unwrap(),
        fs::metadata(&store_zip).unwrap().len()
    );

    let verify = run_cli(
        &config,
        &[
            "verify",
            "--app-dir",
            &app_dir,
            "--zip",
            &text(&store_zip),
            "--json",
        ],
    );
    assert_success(&verify);
    let verified = parse_stdout_json(&verify);
    assert_eq!(verified["appId"], json!("ai-draw"));
    assert_eq!(verified["version"], json!("0.1.9"));
    assert_eq!(verified["artifact"]["sha256"], json!(sha256));
    let checks: Vec<&str> = verified["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|check| check["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        checks,
        vec![
            "packaged-manifest",
            "icon",
            "windows-executable",
            "no-reserved-data-dir"
        ]
    );
    assert!(verified["catalog"].is_null());

    let unpacked = dir.path().join("unpacked");
    unpack_zip_safe(&store_zip, &unpacked).unwrap();
    let store_manifest: Value =
        serde_json::from_str(&fs::read_to_string(unpacked.join("fw-app.json")).unwrap()).unwrap();
    assert_eq!(store_manifest["version"], json!("0.1.9"));
    assert_eq!(store_manifest["package"]["icon"], json!("assets/icon.svg"));
    assert_eq!(
        store_manifest["package"]["windowsExecutable"],
        json!("bin/ai-draw.exe")
    );
    assert!(unpacked.join("assets").join("icon.svg").is_file());
    assert!(unpacked.join("bin").join("ai-draw.exe").is_file());

    let exploded_dir = dir.path().join("exploded");
    let exploded = run_cli(
        &config,
        &[
            "pack",
            "--app-dir",
            &app_dir,
            "--input",
            &raw_zip,
            "--form",
            "exploded",
            "--out-dir",
            &text(&exploded_dir),
            "--json",
        ],
    );
    assert_success(&exploded);
    let exploded_json = parse_stdout_json(&exploded);
    assert_eq!(exploded_json["path"], json!(text(&exploded_dir)));
    assert!(exploded_json["sha256"].is_null());
    assert!(exploded_json["sizeBytes"].is_null());
    assert!(exploded_dir.join("assets").join("icon.svg").is_file());
    assert!(exploded_dir.join("bin").join("ai-draw.exe").is_file());
    assert!(exploded_dir.join("fw-app.json").is_file());
}

#[test]
fn verify_rejects_tampered_packages_and_compares_local_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(&dir.path().join("cfg"), None, None);
    let fixture = create_app_fixture(dir.path());
    let app_dir = text(&fixture.app_dir);
    let store_zip = build_store_zip(&fixture, &dir.path().join("store"));
    let store_zip_text = text(&store_zip);
    let sha256 = sha256_file_hex(&store_zip).unwrap();

    let tampered_root = dir.path().join("tampered");
    unpack_zip_safe(&store_zip, &tampered_root).unwrap();
    let tampered_manifest_path = tampered_root.join("fw-app.json");
    let mut tampered_manifest: Value =
        serde_json::from_str(&fs::read_to_string(&tampered_manifest_path).unwrap()).unwrap();
    tampered_manifest["version"] = json!("9.9.9");
    fs::write(
        &tampered_manifest_path,
        serde_json::to_string_pretty(&tampered_manifest).unwrap(),
    )
    .unwrap();
    let tampered_zip = dir.path().join("tampered.zip");
    pack_zip_dir(&tampered_root, &tampered_zip).unwrap();
    let tampered = run_cli(
        &config,
        &[
            "verify",
            "--app-dir",
            &app_dir,
            "--zip",
            &text(&tampered_zip),
            "--json",
        ],
    );
    assert_exit_code(&tampered, 1);
    assert!(
        stderr_text(&tampered).contains("包内版本"),
        "{}",
        stderr_text(&tampered)
    );

    let catalog_path = dir.path().join("catalog.json");
    fs::write(
        &catalog_path,
        serde_json::to_string_pretty(&catalog_document(&sha256)).unwrap(),
    )
    .unwrap();
    let matched = run_cli(
        &config,
        &[
            "verify",
            "--app-dir",
            &app_dir,
            "--zip",
            &store_zip_text,
            "--catalog",
            &text(&catalog_path),
            "--json",
        ],
    );
    assert_success(&matched);
    let matched_json = parse_stdout_json(&matched);
    let checks: Vec<&str> = matched_json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|check| check["name"].as_str().unwrap())
        .collect();
    assert_eq!(checks.last().copied(), Some("catalog-entry"));
    assert_eq!(matched_json["catalog"]["id"], json!("ai-draw"));
    assert_eq!(matched_json["catalog"]["version"], json!("0.1.9"));
    assert_eq!(matched_json["catalog"]["sha256"], json!(sha256));

    let mismatch_path = dir.path().join("catalog-mismatch.json");
    fs::write(
        &mismatch_path,
        serde_json::to_string_pretty(&catalog_document(&"0".repeat(64))).unwrap(),
    )
    .unwrap();
    let mismatch = run_cli(
        &config,
        &[
            "verify",
            "--app-dir",
            &app_dir,
            "--zip",
            &store_zip_text,
            "--catalog",
            &text(&mismatch_path),
            "--json",
        ],
    );
    assert_exit_code(&mismatch, 1);
    assert!(
        stderr_text(&mismatch).contains("目录条目 sha256"),
        "{}",
        stderr_text(&mismatch)
    );
}

// ---------------------------------------------------------------------------
// check-deps
// ---------------------------------------------------------------------------

#[test]
fn check_deps_single_app_reports_status_and_exit_code() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(&dir.path().join("cfg"), None, None);

    let ok_app = create_dependency_app(dir.path(), "ok-app", "~2.11.0", "2.11.1", "2.11.1");
    let ok = run_cli(
        &config,
        &["check-deps", "--app-dir", &text(&ok_app), "--json"],
    );
    assert_success(&ok);
    let reports = parse_stdout_json(&ok);
    assert_eq!(reports.as_array().unwrap().len(), 1);
    assert_eq!(reports[0]["appName"], json!("ok-app"));
    assert_eq!(reports[0]["status"], json!("ok"));
    assert_eq!(reports[0]["detail"], json!(""));
    assert_eq!(
        reports[0]["entries"][0]["packageName"],
        json!("@tauri-apps/api")
    );

    let loose_app = create_dependency_app(dir.path(), "loose-app", "^2.11.0", "2.11.1", "2.11.1");
    let loose = run_cli(
        &config,
        &["check-deps", "--app-dir", &text(&loose_app), "--json"],
    );
    assert_success(&loose);
    let reports = parse_stdout_json(&loose);
    assert_eq!(reports[0]["status"], json!("loose"));
    assert_eq!(reports[0]["entries"][0]["status"], json!("loose"));

    let drift_app = create_dependency_app(dir.path(), "drift-app", "~2.11.0", "2.12.9", "2.11.1");
    let drift = run_cli(
        &config,
        &["check-deps", "--app-dir", &text(&drift_app), "--json"],
    );
    assert_exit_code(&drift, 1);
    let reports = parse_stdout_json(&drift);
    assert_eq!(reports[0]["status"], json!("failing"));
    assert_eq!(reports[0]["entries"][0]["status"], json!("drift"));
    assert_eq!(reports[0]["entries"][0]["suggestedRange"], json!("~2.11.0"));

    let human = run_cli(&config, &["check-deps", "--app-dir", &text(&drift_app)]);
    assert_exit_code(&human, 1);
    assert!(stdout_text(&human).contains("[失败]"));
    assert!(stdout_text(&human).contains("drift-app"));
}

#[test]
fn check_deps_reads_v1_and_legacy_registries() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_config(&dir.path().join("cfg"), None, None);
    let ok_app = create_dependency_app(dir.path(), "ok-app", "~2.11.0", "2.11.1", "2.11.1");
    let drift_app = create_dependency_app(dir.path(), "drift-app", "~2.11.0", "2.12.9", "2.11.1");
    let ghost_app = dir.path().join("ghost-app");

    let v1_registry = dir.path().join("registry.json");
    fs::write(
        &v1_registry,
        serde_json::to_string_pretty(&json!({
            "version": 1,
            "repos": {
                "ok-app": { "path": text(&ok_app) },
                "drift-app": { "path": text(&drift_app) },
                "ghost-app": { "path": text(&ghost_app) }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let scanned = run_cli(
        &config,
        &["check-deps", "--registry", &text(&v1_registry), "--json"],
    );
    assert_exit_code(&scanned, 1);
    let reports = parse_stdout_json(&scanned);
    let rows: Vec<(&str, &str)> = reports
        .as_array()
        .unwrap()
        .iter()
        .map(|report| {
            (
                report["appName"].as_str().unwrap(),
                report["status"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            ("drift-app", "failing"),
            ("ghost-app", "unavailable"),
            ("ok-app", "ok")
        ]
    );
    assert!(reports[1]["detail"]
        .as_str()
        .unwrap()
        .contains("应用目录不存在"));

    let legacy_registry = dir.path().join("app-registry.json");
    fs::write(
        &legacy_registry,
        serde_json::to_string_pretty(&json!({
            "apps": { "ok-app": text(&ok_app) }
        }))
        .unwrap(),
    )
    .unwrap();
    let scanned = run_cli(
        &config,
        &[
            "check-deps",
            "--registry",
            &text(&legacy_registry),
            "--json",
        ],
    );
    assert_success(&scanned);
    let reports = parse_stdout_json(&scanned);
    assert_eq!(reports[0]["appName"], json!("ok-app"));
    assert_eq!(reports[0]["status"], json!("ok"));
}

#[test]
fn check_deps_scans_registered_apps_through_eucli_run_shim() {
    let dir = tempfile::tempdir().unwrap();
    let ok_app = create_dependency_app(dir.path(), "ok-app", "~2.11.0", "2.11.1", "2.11.1");
    let missing_app = dir.path().join("missing-app");

    let mixed_payload = json!([
        { "id": "ok-app", "path": text(&ok_app), "ok": true },
        { "id": "missing-app", "path": text(&missing_app), "ok": false, "error": "应用目录不存在" }
    ]);
    let mixed_shim = write_stdout_shim(
        dir.path(),
        "mock-eucli-run-mixed",
        None,
        &[mixed_payload.to_string()],
        0,
    );
    let mixed_config = write_config(&dir.path().join("cfg-mixed"), None, Some(&mixed_shim));
    let mixed = run_cli(&mixed_config, &["check-deps", "--json"]);
    assert_exit_code(&mixed, 1);
    let reports = parse_stdout_json(&mixed);
    let rows: Vec<(&str, &str)> = reports
        .as_array()
        .unwrap()
        .iter()
        .map(|report| {
            (
                report["appName"].as_str().unwrap(),
                report["status"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(rows, vec![("missing-app", "unavailable"), ("ok-app", "ok")]);
    assert_eq!(reports[0]["detail"], json!("应用目录不存在"));

    let healthy_payload = json!([
        { "id": "ok-app", "path": text(&ok_app), "ok": true }
    ]);
    let healthy_shim = write_stdout_shim(
        dir.path(),
        "mock-eucli-run-healthy",
        None,
        &[healthy_payload.to_string()],
        0,
    );
    let healthy_config = write_config(&dir.path().join("cfg-healthy"), None, Some(&healthy_shim));
    let healthy = run_cli(&healthy_config, &["check-deps", "--json"]);
    assert_success(&healthy);
    let reports = parse_stdout_json(&healthy);
    assert_eq!(reports[0]["status"], json!("ok"));
}

// ---------------------------------------------------------------------------
// publish / unpublish
// ---------------------------------------------------------------------------

#[test]
fn publish_verifies_offline_before_calling_eucli_release() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = create_app_fixture(dir.path());
    let (release_shim, release_args, entry_snapshot) = write_release_shim(dir.path(), 0);
    let config = write_config(&dir.path().join("cfg"), Some(&release_shim), None);
    let broken_zip = build_broken_store_zip(dir.path(), &fixture.app_dir);

    let output = run_cli(
        &config,
        &[
            "publish",
            "--app-dir",
            &text(&fixture.app_dir),
            "--zip",
            &text(&broken_zip),
            "--json",
        ],
    );
    assert_exit_code(&output, 1);
    assert!(
        stderr_text(&output).contains("缺少入口程序"),
        "{}",
        stderr_text(&output)
    );
    assert!(
        !release_args.exists(),
        "离线校验失败时不得调用 eucli-release"
    );
    assert!(!entry_snapshot.exists());
}

#[test]
fn publish_dry_run_forwards_exact_arguments_and_catalog_entry() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = create_app_fixture(dir.path());
    let store_zip = build_store_zip(&fixture, &dir.path().join("store"));
    let (release_shim, release_args, entry_snapshot) = write_release_shim(dir.path(), 0);
    let run_log = dir.path().join("run.args");
    let run_shim = write_stdout_shim(
        dir.path(),
        "mock-eucli-run-path",
        Some(&run_log),
        &[text(&fixture.app_dir)],
        0,
    );
    let config = write_config(
        &dir.path().join("cfg"),
        Some(&release_shim),
        Some(&run_shim),
    );

    let output = run_cli(
        &config,
        &[
            "--index-repo",
            "acme-org/beta-index",
            "--index-branch",
            "beta",
            "--index-file",
            "channels/beta.json",
            "publish",
            "--app",
            "ai-draw",
            "--release-repo",
            "acme-org/ai-draw-custom",
            "--zip",
            &text(&store_zip),
            "--dry-run",
            "--json",
        ],
    );
    assert_success(&output);
    assert_eq!(parse_stdout_json(&output), json!({ "ok": true }));

    assert_eq!(read_lines(&run_log), strings(&["path", "ai-draw"]));

    let forwarded = read_lines(&release_args);
    assert_eq!(forwarded.len(), 36, "{forwarded:?}");
    let entry_path = forwarded[12].clone();
    assert!(!entry_path.is_empty());
    assert_eq!(
        forwarded,
        expected_publish_args(&PublishArgsSpec {
            release_repo: "acme-org/ai-draw-custom",
            asset: &store_zip,
            entry: &entry_path,
            index_repo: "acme-org/beta-index",
            index_branch: "beta",
            index_file: "channels/beta.json",
            force: false,
            dry_run: true,
        })
    );

    let entry: Value = serde_json::from_str(&fs::read_to_string(&entry_snapshot).unwrap()).unwrap();
    assert_eq!(entry["type"], json!("desktop-app"));
    assert_eq!(entry["id"], json!("ai-draw"));
    assert_eq!(entry["name"], json!("AI Draw"));
    assert_eq!(entry["description"], json!("画画"));
    assert_eq!(entry["version"], json!("0.1.9"));
    assert_eq!(entry["icon"]["type"], json!("data"));
    assert!(entry["icon"]["dataUrl"]
        .as_str()
        .unwrap()
        .starts_with("data:image/svg+xml;base64,"));
    assert_eq!(
        entry["platforms"]["windows"]["downloadUrl"],
        json!("{{downloadUrl}}")
    );
    assert_eq!(entry["platforms"]["windows"]["sha256"], json!("{{sha256}}"));
    assert_eq!(
        entry["platforms"]["windows"]["sizeBytes"],
        json!("{{sizeBytes}}")
    );
    assert_eq!(
        entry["commands"],
        json!([{ "id": "open", "title": "打开" }])
    );
}

#[test]
fn publish_without_zip_uses_latest_external_artifact_and_forwards_force() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = create_app_fixture(dir.path());
    let (release_shim, release_args, _entry_snapshot) = write_release_shim(dir.path(), 0);
    let config_dir = dir.path().join("cfg");
    let config = write_config(&config_dir, Some(&release_shim), None);

    let packed = run_cli(
        &config,
        &[
            "pack",
            "--app-dir",
            &text(&fixture.app_dir),
            "--input",
            &text(&fixture.raw_zip),
            "--json",
        ],
    );
    assert_success(&packed);
    let dist_zip = PathBuf::from(parse_stdout_json(&packed)["path"].as_str().unwrap());
    let expected_dir = config_dir.join("dist").join("ai-draw");
    assert_eq!(
        dist_zip.parent().unwrap(),
        std::path::absolute(&expected_dir).unwrap()
    );
    assert!(!fixture.app_dir.join("dist").exists());

    let output = run_cli(
        &config,
        &[
            "publish",
            "--app-dir",
            &text(&fixture.app_dir),
            "--force",
            "--json",
        ],
    );
    assert_success(&output);

    let forwarded = read_lines(&release_args);
    assert_eq!(forwarded.len(), 36, "{forwarded:?}");
    let entry_path = forwarded[12].clone();
    assert_eq!(
        forwarded,
        expected_publish_args(&PublishArgsSpec {
            release_repo: "noelle-silva/ai-draw",
            asset: &dist_zip,
            entry: &entry_path,
            index_repo: "noelle-silva/fast-window-plugins-download",
            index_branch: "main",
            index_file: "catalog.json",
            force: true,
            dry_run: false,
        })
    );
}

#[test]
fn publish_fails_fast_when_git_origin_is_not_github_and_release_repo_omitted() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = create_app_fixture(dir.path());
    let store_zip = build_store_zip(&fixture, &dir.path().join("store"));
    let (release_shim, release_args, _entry_snapshot) = write_release_shim(dir.path(), 0);
    let config = write_config(&dir.path().join("cfg"), Some(&release_shim), None);

    let set_remote = Command::new("git")
        .arg("-C")
        .arg(&fixture.app_dir)
        .args([
            "remote",
            "set-url",
            "origin",
            "https://gitlab.com/noelle-silva/ai-draw.git",
        ])
        .output()
        .unwrap();
    assert!(set_remote.status.success());

    let failed = run_cli(
        &config,
        &[
            "publish",
            "--app-dir",
            &text(&fixture.app_dir),
            "--zip",
            &text(&store_zip),
            "--dry-run",
        ],
    );
    assert_exit_code(&failed, 1);
    let stderr = stderr_text(&failed);
    assert!(stderr.contains("不是有效的 GitHub 仓库"), "{stderr}");
    assert!(stderr.contains("--release-repo"), "{stderr}");
    assert!(
        !release_args.exists(),
        "origin 解析失败时不得调用 eucli-release"
    );

    // Explicitly passing --release-repo succeeds even when git origin is non-GitHub.
    let overridden = run_cli(
        &config,
        &[
            "publish",
            "--app-dir",
            &text(&fixture.app_dir),
            "--zip",
            &text(&store_zip),
            "--release-repo",
            "noelle-silva/ai-draw-override",
            "--dry-run",
            "--json",
        ],
    );
    assert_success(&overridden);
    let forwarded = read_lines(&release_args);
    assert_eq!(forwarded[1], "--release-repo");
    assert_eq!(forwarded[2], "noelle-silva/ai-draw-override");
}

#[test]
fn publish_with_build_runs_eucli_run_packs_verifies_and_publishes() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = create_app_fixture(dir.path());
    // The action writes a fresh raw ZIP outside both the application tree and
    // the store output directory, so a store package in the output directory
    // can only come from the `--build` chain.
    let build_artifact = dir.path().join("build-out").join("ai-draw-0.1.9.zip");
    let (run_shim, run_log) = write_run_shim(
        dir.path(),
        &RunShimSpec {
            app_dir: &fixture.app_dir,
            template_zip: &fixture.raw_zip,
            artifact_path: &build_artifact,
            branch: None,
            declared_actions: &[BUILD_ACTION],
            cleanup_exit_code: 0,
        },
    );
    let (release_shim, release_args, _entry_snapshot) = write_release_shim(dir.path(), 0);
    let config_dir = dir.path().join("cfg");
    let config = write_config(&config_dir, Some(&release_shim), Some(&run_shim));

    let output = run_cli(
        &config,
        &[
            "publish",
            "--app",
            "ai-draw",
            "--build",
            "--dry-run",
            "--json",
        ],
    );
    assert_success(&output);
    assert_eq!(parse_stdout_json(&output), json!({ "ok": true }));

    assert_eq!(
        read_calls(&run_log),
        vec![
            strings(&["path", "ai-draw"]),
            strings(&["run", "ai-draw", BUILD_ACTION, "--json"]),
            strings(&["actions", "ai-draw", "--json"]),
        ]
    );

    let dist_zip = config_dir
        .join("dist")
        .join("ai-draw")
        .join("ai-draw-0.1.9.zip");
    assert!(dist_zip.is_file(), "--build 应把商店包写入外部产出目录");
    assert!(!fixture.app_dir.join("dist").exists());
    let sha256 = sha256_file_hex(&dist_zip).unwrap();

    let forwarded = read_lines(&release_args);
    let entry_path = forwarded[12].clone();
    assert_eq!(
        forwarded,
        expected_publish_args(&PublishArgsSpec {
            release_repo: "noelle-silva/ai-draw",
            asset: &dist_zip,
            entry: &entry_path,
            index_repo: "noelle-silva/fast-window-plugins-download",
            index_branch: "main",
            index_file: "catalog.json",
            force: false,
            dry_run: true,
        })
    );

    // The published package is the store package built from the build output,
    // not the raw ZIP the action produced.
    let inspect = tempfile::tempdir().unwrap();
    unpack_zip_safe(&dist_zip, inspect.path()).unwrap();
    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(inspect.path().join("fw-app.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["id"], json!("ai-draw"));
    assert_eq!(manifest["version"], json!("0.1.9"));
    assert!(inspect.path().join("bin").join("ai-draw.exe").is_file());
    assert!(inspect.path().join("assets").join("icon.svg").is_file());
    assert_eq!(sha256.len(), 64);
}

#[test]
fn pack_verify_and_publish_build_never_write_into_app_dir() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = create_app_fixture(dir.path());
    let build_artifact = dir.path().join("build-out").join("ai-draw-0.1.9.zip");
    let (run_shim, _run_log) = write_run_shim(
        dir.path(),
        &RunShimSpec {
            app_dir: &fixture.app_dir,
            template_zip: &fixture.raw_zip,
            artifact_path: &build_artifact,
            branch: None,
            declared_actions: &[BUILD_ACTION],
            cleanup_exit_code: 0,
        },
    );
    let (release_shim, _release_args, _entry_snapshot) = write_release_shim(dir.path(), 0);
    let config_dir = dir.path().join("cfg");
    let config = write_config(&config_dir, Some(&release_shim), Some(&run_shim));
    let app_dir_text = text(&fixture.app_dir);
    let before = snapshot_tree(&fixture.app_dir);

    let packed = run_cli(
        &config,
        &[
            "pack",
            "--app-dir",
            &app_dir_text,
            "--input",
            &text(&fixture.raw_zip),
            "--json",
        ],
    );
    assert_success(&packed);
    let packed_json = parse_stdout_json(&packed);
    let store_zip = PathBuf::from(packed_json["path"].as_str().unwrap());
    assert_eq!(
        store_zip.parent().unwrap(),
        std::path::absolute(config_dir.join("dist").join("ai-draw")).unwrap()
    );

    let verified = run_cli(&config, &["verify", "--app-dir", &app_dir_text, "--json"]);
    assert_success(&verified);
    let verified_json = parse_stdout_json(&verified);
    assert_eq!(verified_json["appId"], json!("ai-draw"));
    assert_eq!(
        verified_json["artifact"]["path"].as_str(),
        Some(text(&store_zip).as_str())
    );

    let published = run_cli(
        &config,
        &[
            "publish",
            "--app",
            "ai-draw",
            "--build",
            "--dry-run",
            "--json",
        ],
    );
    assert_success(&published);

    // The application source tree must be byte-for-byte untouched: no new
    // files, no new directories (especially no `dist`), no mtime changes.
    assert!(!fixture.app_dir.join("dist").exists());
    assert!(!fixture
        .app_dir
        .join(".fast-window-dev-protocol")
        .join("dist")
        .exists());
    assert_tree_unchanged(&fixture.app_dir, &before);
}

#[test]
fn config_store_out_dir_controls_default_pack_verify_and_publish() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = create_app_fixture(dir.path());
    let build_artifact = dir.path().join("build-out").join("ai-draw-0.1.9.zip");
    let (run_shim, _run_log) = write_run_shim(
        dir.path(),
        &RunShimSpec {
            app_dir: &fixture.app_dir,
            template_zip: &fixture.raw_zip,
            artifact_path: &build_artifact,
            branch: None,
            declared_actions: &[BUILD_ACTION],
            cleanup_exit_code: 0,
        },
    );
    let (release_shim, release_args, _entry_snapshot) = write_release_shim(dir.path(), 0);
    let config_dir = dir.path().join("cfg");
    let config = write_config(&config_dir, Some(&release_shim), Some(&run_shim));
    let app_dir_text = text(&fixture.app_dir);

    let set = run_cli(&config, &["config", "set", "--store-out-dir", "custom-out"]);
    assert_success(&set);

    let shown = run_cli(&config, &["config", "show", "--json"]);
    assert_success(&shown);
    assert_eq!(
        parse_stdout_json(&shown)["config"]["store_out_dir"],
        json!("custom-out")
    );
    let shown_text = run_cli(&config, &["config", "show"]);
    assert_success(&shown_text);
    assert!(
        stdout_text(&shown_text).contains("store_out_dir：custom-out"),
        "{}",
        stdout_text(&shown_text)
    );

    let expected_dir = std::path::absolute(config_dir.join("custom-out").join("ai-draw")).unwrap();
    let before = snapshot_tree(&fixture.app_dir);

    let packed = run_cli(
        &config,
        &[
            "pack",
            "--app-dir",
            &app_dir_text,
            "--input",
            &text(&fixture.raw_zip),
            "--json",
        ],
    );
    assert_success(&packed);
    let store_zip = PathBuf::from(parse_stdout_json(&packed)["path"].as_str().unwrap());
    assert_eq!(store_zip.parent().unwrap(), expected_dir);
    assert!(store_zip.is_file());

    let verified = run_cli(&config, &["verify", "--app-dir", &app_dir_text, "--json"]);
    assert_success(&verified);
    assert_eq!(
        parse_stdout_json(&verified)["artifact"]["path"].as_str(),
        Some(text(&store_zip).as_str())
    );

    let published = run_cli(
        &config,
        &["publish", "--app-dir", &app_dir_text, "--dry-run", "--json"],
    );
    assert_success(&published);

    let rebuilt = run_cli(
        &config,
        &[
            "publish",
            "--app",
            "ai-draw",
            "--build",
            "--dry-run",
            "--json",
        ],
    );
    assert_success(&rebuilt);

    // Every publish forwarded an asset that lives in the configured external
    // directory, never inside the application source tree.
    let forwarded = read_lines(&release_args);
    let assets: Vec<&str> = forwarded
        .windows(2)
        .filter(|pair| pair[0] == "--asset")
        .map(|pair| pair[1].as_str())
        .collect();
    assert_eq!(assets.len(), 2, "{forwarded:?}");
    for asset in assets {
        assert!(
            Path::new(asset).starts_with(&expected_dir),
            "asset 不在外部产出目录：{asset}"
        );
    }

    assert!(!fixture.app_dir.join("dist").exists());
    assert!(!config_dir.join("dist").exists());
    assert_tree_unchanged(&fixture.app_dir, &before);
}

#[test]
fn publish_build_respects_explicit_out_dir() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = create_app_fixture(dir.path());
    let build_artifact = dir.path().join("build-out").join("ai-draw-0.1.9.zip");
    let (run_shim, run_log) = write_run_shim(
        dir.path(),
        &RunShimSpec {
            app_dir: &fixture.app_dir,
            template_zip: &fixture.raw_zip,
            artifact_path: &build_artifact,
            branch: None,
            declared_actions: &[BUILD_ACTION],
            cleanup_exit_code: 0,
        },
    );
    let (release_shim, release_args, _entry_snapshot) = write_release_shim(dir.path(), 0);
    let config_dir = dir.path().join("cfg");
    let config = write_config(&config_dir, Some(&release_shim), Some(&run_shim));
    let explicit_out = dir.path().join("explicit-store");
    let expected_asset = explicit_out.join("ai-draw-0.1.9.zip");

    let output = run_cli(
        &config,
        &[
            "publish",
            "--app",
            "ai-draw",
            "--build",
            "--out-dir",
            &text(&explicit_out),
            "--dry-run",
            "--json",
        ],
    );
    assert_success(&output);
    assert_eq!(parse_stdout_json(&output), json!({ "ok": true }));

    assert_eq!(
        read_calls(&run_log),
        vec![
            strings(&["path", "ai-draw"]),
            strings(&["run", "ai-draw", BUILD_ACTION, "--json"]),
            strings(&["actions", "ai-draw", "--json"]),
        ]
    );
    assert!(
        expected_asset.is_file(),
        "商店包应落盘到 --out-dir：{}",
        expected_asset.display()
    );
    assert!(!config_dir.join("dist").exists());
    assert!(!fixture.app_dir.join("dist").exists());

    let forwarded = read_lines(&release_args);
    let entry_path = forwarded[12].clone();
    assert_eq!(
        forwarded,
        expected_publish_args(&PublishArgsSpec {
            release_repo: "noelle-silva/ai-draw",
            asset: &expected_asset,
            entry: &entry_path,
            index_repo: "noelle-silva/fast-window-plugins-download",
            index_branch: "main",
            index_file: "catalog.json",
            force: false,
            dry_run: true,
        })
    );

    let conflicted = run_cli(
        &config,
        &[
            "publish",
            "--app-dir",
            &text(&fixture.app_dir),
            "--build",
            "--out-dir",
            &text(&explicit_out),
            "--zip",
            &text(&fixture.raw_zip),
            "--dry-run",
            "--json",
        ],
    );
    assert_exit_code(&conflicted, 2);
    assert!(
        stderr_text(&conflicted).contains("--out-dir")
            || stderr_text(&conflicted).contains("--zip"),
        "{}",
        stderr_text(&conflicted)
    );
}

#[test]
fn publish_build_runs_cleanup_action_after_success_with_branch_arg() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = create_app_fixture(dir.path());
    let branch = "000-ephemeral/pkg-123";
    let (config, run_log, release_args) = write_cleanup_scenario(
        dir.path(),
        &fixture,
        Some(branch),
        &[BUILD_ACTION, CLEANUP_ACTION],
        0,
        0,
    );

    let output = run_cli(
        &config,
        &[
            "publish",
            "--app",
            "ai-draw",
            "--build",
            "--dry-run",
            "--json",
        ],
    );
    assert_success(&output);
    assert_eq!(parse_stdout_json(&output), json!({ "ok": true }));

    assert_eq!(
        read_calls(&run_log),
        vec![
            strings(&["path", "ai-draw"]),
            strings(&["run", "ai-draw", BUILD_ACTION, "--json"]),
            strings(&["actions", "ai-draw", "--json"]),
            strings(&["run", "ai-draw", CLEANUP_ACTION, "--json", "--", branch]),
        ]
    );

    // The cleanup call arrives strictly after `eucli-release publish`.
    let timeline = read_lines(&timeline_log(dir.path()));
    let release_index = timeline
        .iter()
        .position(|entry| entry == "release:publish")
        .unwrap_or_else(|| panic!("缺少 release:publish 调用：{timeline:?}"));
    let cleanup_index = timeline
        .iter()
        .position(|entry| entry == &format!("run:run:{CLEANUP_ACTION}"))
        .unwrap_or_else(|| panic!("缺少收尾调用：{timeline:?}"));
    assert!(
        release_index < cleanup_index,
        "收尾动作必须在发布之后：{timeline:?}"
    );
    assert_eq!(read_lines(&release_args)[0], "publish");
}

#[test]
fn publish_build_runs_cleanup_action_even_when_release_fails() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = create_app_fixture(dir.path());
    let branch = "000-ephemeral/pkg-456";
    let (config, run_log, release_args) = write_cleanup_scenario(
        dir.path(),
        &fixture,
        Some(branch),
        &[BUILD_ACTION, CLEANUP_ACTION],
        3,
        0,
    );

    let output = run_cli(
        &config,
        &[
            "publish",
            "--app",
            "ai-draw",
            "--build",
            "--dry-run",
            "--json",
        ],
    );
    assert_exit_code(&output, 1);
    assert!(
        stderr_text(&output).contains("release-upload-broke"),
        "{}",
        stderr_text(&output)
    );

    let calls = read_calls(&run_log);
    assert_eq!(
        calls.last(),
        Some(&strings(&[
            "run",
            "ai-draw",
            CLEANUP_ACTION,
            "--json",
            "--",
            branch
        ])),
        "{calls:?}"
    );
    assert_eq!(read_lines(&release_args)[0], "publish");
}

#[test]
fn publish_build_skips_cleanup_when_repo_does_not_declare_it() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = create_app_fixture(dir.path());
    let (config, run_log, _release_args) = write_cleanup_scenario(
        dir.path(),
        &fixture,
        Some("000-ephemeral/pkg-789"),
        &[BUILD_ACTION],
        0,
        0,
    );

    let output = run_cli(
        &config,
        &[
            "publish",
            "--app",
            "ai-draw",
            "--build",
            "--dry-run",
            "--json",
        ],
    );
    assert_success(&output);
    assert_eq!(parse_stdout_json(&output), json!({ "ok": true }));

    assert_eq!(
        read_calls(&run_log),
        vec![
            strings(&["path", "ai-draw"]),
            strings(&["run", "ai-draw", BUILD_ACTION, "--json"]),
            strings(&["actions", "ai-draw", "--json"]),
        ]
    );
    let timeline = read_lines(&timeline_log(dir.path()));
    assert!(
        !timeline
            .iter()
            .any(|entry| entry == &format!("run:run:{CLEANUP_ACTION}")),
        "未声明收尾动作时不得调用：{timeline:?}"
    );
}

#[test]
fn publish_build_fails_when_cleanup_fails_after_publish_success() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = create_app_fixture(dir.path());
    let (config, run_log, _release_args) = write_cleanup_scenario(
        dir.path(),
        &fixture,
        Some("000-ephemeral/pkg-999"),
        &[BUILD_ACTION, CLEANUP_ACTION],
        0,
        4,
    );

    let output = run_cli(
        &config,
        &[
            "publish",
            "--app",
            "ai-draw",
            "--build",
            "--dry-run",
            "--json",
        ],
    );
    assert_exit_code(&output, 1);
    let stderr = stderr_text(&output);
    assert!(stderr.contains(CLEANUP_ACTION), "{stderr}");
    assert!(stderr.contains("退出码 4"), "{stderr}");
    assert!(stderr.contains("cleanup-broke"), "{stderr}");

    // The publish succeeded remotely, but the leaked ephemeral branch makes the
    // whole command fail with the cleanup error surfaced.
    let calls = read_calls(&run_log);
    assert_eq!(
        calls.last(),
        Some(&strings(&[
            "run",
            "ai-draw",
            CLEANUP_ACTION,
            "--json",
            "--",
            "000-ephemeral/pkg-999"
        ])),
        "{calls:?}"
    );
    let timeline = read_lines(&timeline_log(dir.path()));
    assert!(
        timeline.iter().any(|entry| entry == "release:publish"),
        "{timeline:?}"
    );
}

#[test]
fn publish_rejects_build_combined_with_zip() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = create_app_fixture(dir.path());
    let config = write_config(&dir.path().join("cfg"), None, None);

    let output = run_cli(
        &config,
        &[
            "publish",
            "--app-dir",
            &text(&fixture.app_dir),
            "--zip",
            &text(&fixture.raw_zip),
            "--build",
            "--json",
        ],
    );
    assert_exit_code(&output, 2);
    assert!(
        stderr_text(&output).contains("--zip"),
        "{}",
        stderr_text(&output)
    );
}

#[test]
fn publish_rejects_build_combined_with_app_dir() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = create_app_fixture(dir.path());
    let config = write_config(&dir.path().join("cfg"), None, None);

    let output = run_cli(
        &config,
        &[
            "publish",
            "--app-dir",
            &text(&fixture.app_dir),
            "--build",
            "--dry-run",
        ],
    );
    assert_exit_code(&output, 1);
    let stderr = stderr_text(&output);
    assert!(stderr.contains("--build 不能与 --app-dir 混用"), "{stderr}");
    assert!(stderr.contains("CF 分支工作树"), "{stderr}");
}

#[test]
fn unpublish_resolves_manifest_id_and_forwards_flags() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = create_app_fixture(dir.path());
    let (release_shim, release_args, _entry_snapshot) = write_release_shim(dir.path(), 0);
    let run_log = dir.path().join("run.args");
    let run_shim = write_stdout_shim(
        dir.path(),
        "mock-eucli-run-path",
        Some(&run_log),
        &[text(&fixture.app_dir)],
        0,
    );
    let config = write_config(
        &dir.path().join("cfg"),
        Some(&release_shim),
        Some(&run_shim),
    );
    let expected = strings(&[
        "unpublish",
        "--index-repo",
        "noelle-silva/fast-window-plugins-download",
        "--index-branch",
        "main",
        "--index-mode",
        "aggregate-array",
        "--index-file",
        "catalog.json",
        "--array-field",
        "apps",
        "--id-field",
        "id",
        "--version-field",
        "version",
        "--timestamp-field",
        "generatedAt",
        "--id",
        "ai-draw",
        "--dry-run",
        "--json",
    ]);

    let by_app = run_cli(
        &config,
        &["unpublish", "--app", "ai-draw", "--dry-run", "--json"],
    );
    assert_success(&by_app);
    assert_eq!(parse_stdout_json(&by_app), json!({ "ok": true }));
    assert_eq!(read_lines(&run_log), strings(&["path", "ai-draw"]));
    assert_eq!(read_lines(&release_args), expected);

    fs::remove_file(&release_args).unwrap();
    fs::remove_file(&run_log).unwrap();
    let by_id = run_cli(
        &config,
        &["unpublish", "--id", "ai-draw", "--dry-run", "--json"],
    );
    assert_success(&by_id);
    assert_eq!(read_lines(&release_args), expected);
    assert!(!run_log.exists(), "直接指定 --id 时不应调用 eucli-run");

    fs::remove_file(&release_args).unwrap();
    let overridden = run_cli(
        &config,
        &[
            "--index-repo",
            "acme-org/beta-index",
            "--index-branch",
            "beta",
            "--index-file",
            "channels/beta.json",
            "unpublish",
            "--id",
            "ai-draw",
            "--json",
        ],
    );
    assert_success(&overridden);
    assert_eq!(
        read_lines(&release_args),
        strings(&[
            "unpublish",
            "--index-repo",
            "acme-org/beta-index",
            "--index-branch",
            "beta",
            "--index-mode",
            "aggregate-array",
            "--index-file",
            "channels/beta.json",
            "--array-field",
            "apps",
            "--id-field",
            "id",
            "--version-field",
            "version",
            "--timestamp-field",
            "generatedAt",
            "--id",
            "ai-draw",
            "--json",
        ])
    );

    fs::remove_file(&release_args).unwrap();
    let invalid = run_cli(&config, &["unpublish", "--id", "bad/id", "--json"]);
    assert_exit_code(&invalid, 1);
    assert!(stderr_text(&invalid).contains("应用 id 不合法"));
    assert!(!release_args.exists());
}
