//! `fw-app.json` manifest protocol: locating, reading and strict validation.
//!
//! The rule set mirrors
//! `fast-window/.fast-window-dev-protocol/modules/fast-window-dev-app-manifest.mjs`:
//! every unknown field is rejected so deprecated keys cannot linger, and the
//! service declaration structure matches the FastWindow host lifecycle.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::common::{is_safe_id, normalize_relative_path};
use crate::error::{FwReleaseError, Result};

/// Manifest file name inside a protocol directory.
pub const MANIFEST_FILE_NAME: &str = "fw-app.json";
/// Desktop application type value.
pub const APP_TYPE_DESKTOP: &str = "desktop-app";
/// Service application type value.
pub const APP_TYPE_SERVICE: &str = "service-app";

const COMMAND_TITLE_MAX_LENGTH: usize = 80;
/// Upper bound of a JSON integer that JavaScript can represent exactly.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const ICON_EXTENSIONS: [&str; 2] = ["png", "svg"];

const MANIFEST_ALLOWED_KEYS: [&str; 9] = [
    "type",
    "id",
    "name",
    "description",
    "versionSource",
    "package",
    "service",
    "commands",
    "reservedNameExemptions",
];
const PACKAGE_ALLOWED_KEYS: [&str; 2] = ["windowsExecutable", "icon"];
const COMMAND_ALLOWED_KEYS: [&str; 2] = ["id", "title"];
const SERVICE_ALLOWED_KEYS: [&str; 3] = ["start", "ready", "stop"];
const SERVICE_START_ALLOWED_KEYS: [&str; 2] = ["args", "environment"];
const SERVICE_READY_ALLOWED_KEYS: [&str; 3] = ["type", "match", "timeoutSeconds"];
const SERVICE_STOP_ALLOWED_KEYS: [&str; 1] = ["type"];

/// A shortcut command declared by the manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppCommand {
    /// Command id, a safe id.
    pub id: String,
    /// Human-readable command title.
    pub title: String,
}

/// A reserved directory name the application is explicitly allowed to ship.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReservedNameExemption {
    /// Single directory name.
    pub name: String,
    /// Why the application needs that directory name.
    pub reason: String,
}

/// Validated facts extracted from a source manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestFacts {
    /// `desktop-app` or `service-app`.
    #[serde(rename = "type")]
    pub app_type: String,
    /// Safe application id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Display description.
    pub description: String,
    /// Relative path of the version declaration file.
    pub version_source: String,
    /// Normalized relative path of the Windows executable.
    pub executable: String,
    /// Normalized relative path of the source icon.
    pub icon: String,
    /// Optional service declaration, preserved verbatim.
    pub service: Option<Value>,
    /// Normalized shortcut commands.
    pub commands: Vec<AppCommand>,
    /// Reserved directory name exemptions.
    pub reserved_name_exemptions: Vec<ReservedNameExemption>,
}

/// Locate the protocol directory of an application.
///
/// Prefers `<app_dir>/.fast-window-dev-protocol/fw-app.json` and falls back to
/// `<app_dir>/fw-app.json`.
pub fn locate_protocol_dir(app_dir: &Path) -> Result<PathBuf> {
    let nested = app_dir.join(".fast-window-dev-protocol");
    if nested.join(MANIFEST_FILE_NAME).is_file() {
        return Ok(nested);
    }
    Ok(app_dir.to_path_buf())
}

/// Read `fw-app.json` from a protocol directory as raw JSON.
pub fn read_manifest_raw(protocol_dir: &Path) -> Result<Value> {
    let manifest_path = protocol_dir.join(MANIFEST_FILE_NAME);
    if !manifest_path.exists() {
        return Err(FwReleaseError::Manifest(format!(
            "找不到应用清单：{MANIFEST_FILE_NAME}"
        )));
    }
    let text = fs::read_to_string(&manifest_path)
        .map_err(|error| FwReleaseError::Manifest(format!("解析应用清单失败：{error}")))?;
    serde_json::from_str(&text)
        .map_err(|error| FwReleaseError::Manifest(format!("解析应用清单失败：{error}")))
}

/// Parse and validate the `reservedNameExemptions` declaration.
///
/// `None` (an absent field) and JSON `null` both mean "no exemptions".
pub fn parse_reserved_name_exemptions(value: Option<&Value>) -> Result<Vec<ReservedNameExemption>> {
    let value = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(value) => value,
    };
    let items = value
        .as_array()
        .ok_or_else(|| FwReleaseError::Manifest("reservedNameExemptions 必须是数组".to_string()))?;
    let mut exemptions: Vec<ReservedNameExemption> = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let where_field = format!("reservedNameExemptions[{index}]");
        let object = item
            .as_object()
            .ok_or_else(|| FwReleaseError::Manifest(format!("{where_field} 必须是对象")))?;
        // The template owns this declaration's rule text; keep its wording.
        for key in object.keys() {
            if key != "name" && key != "reason" {
                return Err(FwReleaseError::Manifest(format!(
                    "{where_field} 不支持的字段 {key}"
                )));
            }
        }
        let name = scalar_trimmed(object.get("name"));
        let reason = scalar_trimmed(object.get("reason"));
        if name.is_empty() {
            return Err(FwReleaseError::Manifest(format!(
                "{where_field}.name 不能为空"
            )));
        }
        if reason.is_empty() {
            return Err(FwReleaseError::Manifest(format!(
                "{where_field}.reason 不能为空"
            )));
        }
        if name == "." || name == ".." || name.contains('/') || name.contains('\\') {
            return Err(FwReleaseError::Manifest(format!(
                "{where_field}.name 必须是单个目录名: {name}"
            )));
        }
        if exemptions.iter().any(|item| item.name == name) {
            return Err(FwReleaseError::Manifest(format!(
                "{where_field}.name 重复: {name}"
            )));
        }
        exemptions.push(ReservedNameExemption { name, reason });
    }
    Ok(exemptions)
}

/// Whether a reserved directory name is explicitly exempted.
pub fn is_reserved_name_exempted(exemptions: &[ReservedNameExemption], name: &str) -> bool {
    exemptions.iter().any(|item| item.name == name)
}

/// Validate a raw manifest value and extract its facts.
pub fn parse_manifest_facts(manifest: &Value) -> Result<ManifestFacts> {
    let top = manifest
        .as_object()
        .ok_or_else(|| FwReleaseError::Manifest("清单 顶层 必须是对象".to_string()))?;
    assert_known_keys(top, "顶层", &MANIFEST_ALLOWED_KEYS)?;

    let app_type = scalar_trimmed(top.get("type"));
    if app_type != APP_TYPE_DESKTOP && app_type != APP_TYPE_SERVICE {
        let shown = empty_placeholder(&app_type);
        return Err(FwReleaseError::Manifest(format!(
            "清单 type 必须为 {APP_TYPE_DESKTOP} 或 {APP_TYPE_SERVICE}：{shown}"
        )));
    }

    let id = scalar_trimmed(top.get("id"));
    if !is_safe_id(&id) {
        return Err(FwReleaseError::Manifest(format!("清单 id 不合法：{id}")));
    }

    let package = top
        .get("package")
        .and_then(Value::as_object)
        .ok_or_else(|| FwReleaseError::Manifest("清单 package 必须是对象".to_string()))?;
    assert_known_keys(package, "package", &PACKAGE_ALLOWED_KEYS)?;

    let name = required_text(top.get("name"), "name")?;
    let description = required_text(top.get("description"), "description")?;
    let version_source = normalize_field(top.get("versionSource"), |value| {
        normalize_relative_path(value, "versionSource")
    })?;
    let executable = executable_fact(package.get("windowsExecutable"))?;
    let icon = icon_fact(package.get("icon"))?;
    let service = service_fact(&app_type, top.get("service"))?;
    let commands = commands_fact(top.get("commands"))?;
    let reserved_name_exemptions =
        parse_reserved_name_exemptions(top.get("reservedNameExemptions"))?;

    Ok(ManifestFacts {
        app_type,
        id,
        name,
        description,
        version_source,
        executable,
        icon,
        service,
        commands,
        reserved_name_exemptions,
    })
}

/// Read and validate the manifest of a protocol directory in one step.
pub fn load_manifest_facts(protocol_dir: &Path) -> Result<ManifestFacts> {
    parse_manifest_facts(&read_manifest_raw(protocol_dir)?)
}

fn executable_fact(value: Option<&Value>) -> Result<String> {
    let executable = normalize_field(value, |raw| {
        normalize_relative_path(raw, "package.windowsExecutable")
    })?;
    if !executable.to_ascii_lowercase().ends_with(".exe") {
        return Err(FwReleaseError::Manifest(format!(
            "清单 package.windowsExecutable 必须指向 .exe：{executable}"
        )));
    }
    Ok(executable)
}

fn icon_fact(value: Option<&Value>) -> Result<String> {
    let icon = normalize_field(value, |raw| normalize_relative_path(raw, "package.icon"))?;
    let extension = Path::new(&icon)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some(extension) if ICON_EXTENSIONS.contains(&extension) => Ok(icon),
        _ => Err(FwReleaseError::Manifest(
            "清单 package.icon 只支持 .png 或 .svg 图标".to_string(),
        )),
    }
}

fn commands_fact(value: Option<&Value>) -> Result<Vec<AppCommand>> {
    let items = match value {
        None => return Ok(Vec::new()),
        Some(value) => value
            .as_array()
            .ok_or_else(|| FwReleaseError::Manifest("清单 commands 必须是数组".to_string()))?,
    };
    let mut commands: Vec<AppCommand> = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let field = format!("commands[{index}]");
        let object = item
            .as_object()
            .ok_or_else(|| FwReleaseError::Manifest(format!("清单 {field} 必须是对象")))?;
        assert_known_keys(object, &field, &COMMAND_ALLOWED_KEYS)?;
        let id = scalar_trimmed(object.get("id"));
        let title = scalar_trimmed(object.get("title"));
        if !is_safe_id(&id) {
            return Err(FwReleaseError::Manifest(format!(
                "清单 {field}.id 不合法：{id}"
            )));
        }
        if commands.iter().any(|command| command.id == id) {
            return Err(FwReleaseError::Manifest(format!(
                "清单 {field}.id 重复：{id}"
            )));
        }
        if title.is_empty() {
            return Err(FwReleaseError::Manifest(format!(
                "清单 {field}.title 不能为空"
            )));
        }
        if title.chars().count() > COMMAND_TITLE_MAX_LENGTH {
            return Err(FwReleaseError::Manifest(format!(
                "清单 {field}.title 不能超过 {COMMAND_TITLE_MAX_LENGTH} 字"
            )));
        }
        commands.push(AppCommand { id, title });
    }
    Ok(commands)
}

fn service_fact(app_type: &str, service: Option<&Value>) -> Result<Option<Value>> {
    if app_type == APP_TYPE_DESKTOP {
        if service.is_some() {
            return Err(FwReleaseError::Manifest(format!(
                "清单 type 为 {APP_TYPE_DESKTOP} 时不允许携带 service 段"
            )));
        }
        return Ok(None);
    }
    let service = service.ok_or_else(|| {
        FwReleaseError::Manifest(format!(
            "清单 type 为 {APP_TYPE_SERVICE} 时必须提供 service 段"
        ))
    })?;
    let object = service
        .as_object()
        .ok_or_else(|| FwReleaseError::Manifest("清单 service 必须是对象".to_string()))?;
    assert_known_keys(object, "service", &SERVICE_ALLOWED_KEYS)?;
    validate_service_start(object.get("start"))?;
    validate_service_ready(object.get("ready"))?;
    validate_service_stop(object.get("stop"))?;
    Ok(Some(service.clone()))
}

fn validate_service_start(start: Option<&Value>) -> Result<()> {
    let start = match start {
        None => return Ok(()),
        Some(start) => start
            .as_object()
            .ok_or_else(|| FwReleaseError::Manifest("清单 service.start 必须是对象".to_string()))?,
    };
    assert_known_keys(start, "service.start", &SERVICE_START_ALLOWED_KEYS)?;
    if let Some(args) = start.get("args") {
        let valid = args
            .as_array()
            .is_some_and(|items| items.iter().all(Value::is_string));
        if !valid {
            return Err(FwReleaseError::Manifest(
                "清单 service.start.args 必须是字符串数组".to_string(),
            ));
        }
    }
    let environment = match start.get("environment") {
        None => return Ok(()),
        Some(environment) => environment.as_object().ok_or_else(|| {
            FwReleaseError::Manifest("清单 service.start.environment 必须是对象".to_string())
        })?,
    };
    for (key, value) in environment {
        if key.is_empty() || key.contains('=') || key.contains('\0') {
            return Err(FwReleaseError::Manifest(format!(
                "清单 service.start.environment 变量名不合法：{key}"
            )));
        }
        let valid = value.as_str().is_some_and(|text| !text.contains('\0'));
        if !valid {
            return Err(FwReleaseError::Manifest(format!(
                "清单 service.start.environment 变量值不合法：{key}"
            )));
        }
    }
    Ok(())
}

fn validate_service_ready(ready: Option<&Value>) -> Result<()> {
    let ready =
        ready.ok_or_else(|| FwReleaseError::Manifest("清单 service.ready 不能为空".to_string()))?;
    let object = ready
        .as_object()
        .ok_or_else(|| FwReleaseError::Manifest("清单 service.ready 必须是对象".to_string()))?;
    assert_known_keys(object, "service.ready", &SERVICE_READY_ALLOWED_KEYS)?;
    let kind = scalar_trimmed(object.get("type"));
    if kind != "log" {
        return Err(FwReleaseError::Manifest(format!(
            "清单 service.ready.type 必须为 log：{}",
            empty_placeholder(&kind)
        )));
    }
    required_text(object.get("match"), "service.ready.match")?;
    if let Some(timeout) = object.get("timeoutSeconds") {
        let valid = timeout
            .as_u64()
            .is_some_and(|seconds| seconds > 0 && seconds <= MAX_SAFE_INTEGER);
        if !valid {
            return Err(FwReleaseError::Manifest(format!(
                "清单 service.ready.timeoutSeconds 必须为正整数：{}",
                compact_scalar(timeout)
            )));
        }
    }
    Ok(())
}

fn validate_service_stop(stop: Option<&Value>) -> Result<()> {
    let stop =
        stop.ok_or_else(|| FwReleaseError::Manifest("清单 service.stop 不能为空".to_string()))?;
    let object = stop
        .as_object()
        .ok_or_else(|| FwReleaseError::Manifest("清单 service.stop 必须是对象".to_string()))?;
    assert_known_keys(object, "service.stop", &SERVICE_STOP_ALLOWED_KEYS)?;
    let kind = scalar_trimmed(object.get("type"));
    if kind != "terminate" {
        return Err(FwReleaseError::Manifest(format!(
            "清单 service.stop.type 必须为 terminate：{}",
            empty_placeholder(&kind)
        )));
    }
    Ok(())
}

/// Require a trimmed non-empty string for a human-readable field.
///
/// Non-string JSON values are treated as empty, matching the reference rule.
fn required_text(value: Option<&Value>, field: &str) -> Result<String> {
    let text = value
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if text.is_empty() {
        return Err(FwReleaseError::Manifest(format!("清单 {field} 不能为空")));
    }
    Ok(text.to_string())
}

/// Normalize a required path field through `normalizer`.
fn normalize_field(
    value: Option<&Value>,
    normalizer: impl Fn(&str) -> Result<String>,
) -> Result<String> {
    let raw = value.map(compact_scalar).unwrap_or_default();
    normalizer(&raw).map_err(|error| FwReleaseError::Manifest(error.to_string()))
}

fn assert_known_keys(object: &Map<String, Value>, field: &str, allowed: &[&str]) -> Result<()> {
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(FwReleaseError::Manifest(format!(
                "清单 {field} 含不支持的字段：{key}"
            )));
        }
    }
    Ok(())
}

fn scalar_trimmed(value: Option<&Value>) -> String {
    compact_scalar_opt(value).trim().to_string()
}

fn compact_scalar_opt(value: Option<&Value>) -> String {
    value.map(compact_scalar).unwrap_or_default()
}

fn compact_scalar(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn empty_placeholder(value: &str) -> &str {
    if value.is_empty() {
        "(empty)"
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn desktop() -> Value {
        json!({
            "type": "desktop-app",
            "id": "sample-app",
            "name": "Sample App",
            "description": "样例应用",
            "versionSource": "release.json",
            "package": { "windowsExecutable": "sample-app.exe", "icon": "assets/icon.svg" },
            "commands": [{ "id": "open", "title": "打开" }],
        })
    }

    fn service() -> Value {
        let mut manifest = desktop();
        let object = manifest.as_object_mut().unwrap();
        object.insert("type".into(), json!("service-app"));
        object.insert("id".into(), json!("sample-service"));
        object.insert(
            "service".into(),
            json!({
                "start": { "args": ["--port", "8080"], "environment": { "MODE": "prod" } },
                "ready": { "type": "log", "match": "is ready", "timeoutSeconds": 30 },
                "stop": { "type": "terminate" },
            }),
        );
        manifest
    }

    fn with_service(patch: Value) -> Value {
        let mut manifest = service();
        let patch_object = patch.as_object().unwrap();
        let service_object = manifest
            .as_object_mut()
            .unwrap()
            .get_mut("service")
            .unwrap()
            .as_object_mut()
            .unwrap();
        for (key, value) in patch_object {
            match value {
                Value::Null => {
                    service_object.remove(key);
                }
                value => {
                    service_object.insert(key.clone(), value.clone());
                }
            }
        }
        manifest
    }

    fn with_package(patch: Value) -> Value {
        let mut manifest = desktop();
        let patch_object = patch.as_object().unwrap();
        let package_object = manifest
            .as_object_mut()
            .unwrap()
            .get_mut("package")
            .unwrap()
            .as_object_mut()
            .unwrap();
        for (key, value) in patch_object {
            package_object.insert(key.clone(), value.clone());
        }
        manifest
    }

    fn error_of(manifest: &Value) -> String {
        parse_manifest_facts(manifest).unwrap_err().to_string()
    }

    #[test]
    fn legal_desktop_manifest_extracts_normalized_facts() {
        let manifest = with_package(json!({ "windowsExecutable": "bin\\sample-app.exe" }));
        let facts = parse_manifest_facts(&manifest).unwrap();
        assert_eq!(facts.app_type, "desktop-app");
        assert_eq!(facts.executable, "bin/sample-app.exe");
        assert_eq!(facts.icon, "assets/icon.svg");
        assert_eq!(facts.service, None);
        assert_eq!(
            facts.commands,
            vec![AppCommand {
                id: "open".into(),
                title: "打开".into()
            }]
        );
        assert!(facts.reserved_name_exemptions.is_empty());
    }

    #[test]
    fn legal_service_manifest_keeps_service_declaration_and_allows_omissions() {
        let manifest = service();
        let facts = parse_manifest_facts(&manifest).unwrap();
        assert_eq!(facts.service, manifest.get("service").cloned());

        let minimal = with_service(json!({
            "start": null,
            "ready": { "type": "log", "match": "is ready" }
        }));
        assert!(parse_manifest_facts(&minimal).is_ok());
    }

    #[test]
    fn whitelist_rejects_unknown_fields_at_every_level() {
        let mut unknown_top = desktop();
        unknown_top
            .as_object_mut()
            .unwrap()
            .insert("displayMode".into(), json!("default"));
        assert!(error_of(&unknown_top).contains("清单 顶层 含不支持的字段：displayMode"));

        assert!(error_of(&with_package(json!({ "extra": 1 })))
            .contains("清单 package 含不支持的字段：extra"));

        let mut command_extra = desktop();
        command_extra["commands"] = json!([{ "id": "open", "title": "打开", "hotkey": "F1" }]);
        assert!(error_of(&command_extra).contains("commands[0] 含不支持的字段：hotkey"));

        assert!(error_of(&with_service(json!({ "restart": true })))
            .contains("清单 service 含不支持的字段：restart"));
        assert!(error_of(&with_service(
            json!({ "ready": { "type": "log", "match": "ok", "pattern": "x" } })
        ))
        .contains("service.ready 含不支持的字段：pattern"));
        assert!(error_of(&with_service(json!({ "start": { "cwd": "x" } })))
            .contains("service.start 含不支持的字段：cwd"));
        assert!(error_of(&with_service(
            json!({ "stop": { "type": "terminate", "signal": 9 } })
        ))
        .contains("service.stop 含不支持的字段：signal"));
    }

    #[test]
    fn type_and_service_section_must_agree() {
        let mut desktop_with_service = desktop();
        desktop_with_service["service"] = service()["service"].clone();
        assert!(error_of(&desktop_with_service).contains("desktop-app 时不允许携带 service 段"));

        let mut service_without_section = service();
        service_without_section
            .as_object_mut()
            .unwrap()
            .remove("service");
        assert!(error_of(&service_without_section).contains("service-app 时必须提供 service 段"));

        let mut wrong_type = desktop();
        wrong_type["type"] = json!("plugin");
        assert!(error_of(&wrong_type).contains("type 必须为 desktop-app 或 service-app"));
    }

    #[test]
    fn service_declaration_structure_matches_host_rules() {
        let cases: Vec<(Value, &str)> = vec![
            (json!({ "ready": null }), "service.ready 不能为空"),
            (json!({ "stop": null }), "service.stop 不能为空"),
            (
                json!({ "ready": { "type": "http", "match": "ok" } }),
                "ready.type 必须为 log：http",
            ),
            (
                json!({ "ready": { "type": "log", "match": "  " } }),
                "service.ready.match 不能为空",
            ),
            (
                json!({ "ready": { "type": "log", "match": "ok", "timeoutSeconds": 0 } }),
                "timeoutSeconds 必须为正整数",
            ),
            (
                json!({ "ready": { "type": "log", "match": "ok", "timeoutSeconds": 1.5 } }),
                "timeoutSeconds 必须为正整数",
            ),
            (
                json!({ "ready": { "type": "log", "match": "ok", "timeoutSeconds": "30" } }),
                "timeoutSeconds 必须为正整数",
            ),
            (
                json!({ "stop": { "type": "kill" } }),
                "stop.type 必须为 terminate：kill",
            ),
            (
                json!({ "start": { "args": ["ok", 1] } }),
                "start.args 必须是字符串数组",
            ),
            (
                json!({ "start": { "environment": { "A=B": "x" } } }),
                "environment 变量名不合法：A=B",
            ),
            (
                json!({ "start": { "environment": { "A": 1 } } }),
                "environment 变量值不合法：A",
            ),
            (
                json!({ "start": { "environment": { "A": "x\u{0}y" } } }),
                "environment 变量值不合法：A",
            ),
        ];
        for (patch, message) in cases {
            let manifest = with_service(patch);
            let error = error_of(&manifest);
            assert!(error.contains(message), "expected {message:?} in {error:?}");
        }
    }

    #[test]
    fn executable_icon_and_version_source_path_rules() {
        assert!(error_of(&with_package(
            json!({ "windowsExecutable": "sample-app.bat" })
        ))
        .contains("必须指向 .exe"));
        assert!(error_of(&with_package(
            json!({ "windowsExecutable": "../sample-app.exe" })
        ))
        .contains("package.windowsExecutable 不安全"));
        assert!(
            error_of(&with_package(json!({ "icon": "assets/icon.ico" })))
                .contains("只支持 .png 或 .svg")
        );
        assert!(error_of(&with_package(json!({ "icon": "C:/icon.png" })))
            .contains("package.icon 不允许是绝对路径"));

        let mut no_package = desktop();
        no_package.as_object_mut().unwrap().remove("package");
        assert!(error_of(&no_package).contains("清单 package 必须是对象"));

        let mut empty_version_source = desktop();
        empty_version_source["versionSource"] = json!("");
        assert!(error_of(&empty_version_source).contains("versionSource 不能为空"));

        let mut blank_name = desktop();
        blank_name["name"] = json!(" ");
        assert!(error_of(&blank_name).contains("清单 name 不能为空"));

        let mut bad_id = desktop();
        bad_id["id"] = json!("a/b");
        assert!(error_of(&bad_id).contains("清单 id 不合法"));
    }

    #[test]
    fn commands_require_array_unique_safe_ids_and_bounded_titles() {
        let mut no_commands = desktop();
        no_commands.as_object_mut().unwrap().remove("commands");
        assert!(parse_manifest_facts(&no_commands)
            .unwrap()
            .commands
            .is_empty());

        let mut not_array = desktop();
        not_array["commands"] = json!({});
        assert!(error_of(&not_array).contains("commands 必须是数组"));

        let mut duplicate = desktop();
        duplicate["commands"] = json!([
            { "id": "a", "title": "一" },
            { "id": "a", "title": "二" }
        ]);
        assert!(error_of(&duplicate).contains("commands[1].id 重复：a"));

        let mut bad_id = desktop();
        bad_id["commands"] = json!([{ "id": "bad id", "title": "一" }]);
        assert!(error_of(&bad_id).contains("commands[0].id 不合法"));

        let mut empty_title = desktop();
        empty_title["commands"] = json!([{ "id": "a", "title": "" }]);
        assert!(error_of(&empty_title).contains("commands[0].title 不能为空"));

        let mut max_title = desktop();
        max_title["commands"] = json!([{ "id": "a", "title": "字".repeat(80) }]);
        assert!(parse_manifest_facts(&max_title).is_ok());

        let mut too_long = desktop();
        too_long["commands"] = json!([{ "id": "a", "title": "字".repeat(81) }]);
        assert!(error_of(&too_long).contains("不能超过 80 字"));
    }

    #[test]
    fn reserved_name_exemptions_use_template_rules() {
        let exemptions = json!([{ "name": "data", "reason": "Flutter 运行资源目录" }]);
        let mut manifest = desktop();
        manifest["reservedNameExemptions"] = exemptions.clone();
        assert_eq!(
            parse_manifest_facts(&manifest)
                .unwrap()
                .reserved_name_exemptions,
            vec![ReservedNameExemption {
                name: "data".into(),
                reason: "Flutter 运行资源目录".into()
            }]
        );

        let mut missing_reason = desktop();
        missing_reason["reservedNameExemptions"] = json!([{ "name": "data" }]);
        assert!(error_of(&missing_reason).contains("reason 不能为空"));

        let mut unknown_field = desktop();
        unknown_field["reservedNameExemptions"] =
            json!([{ "name": "data", "reason": "x", "extra": 1 }]);
        assert!(error_of(&unknown_field).contains("不支持的字段 extra"));

        let mut separator_name = desktop();
        separator_name["reservedNameExemptions"] = json!([{ "name": "a/b", "reason": "x" }]);
        assert!(error_of(&separator_name).contains("必须是单个目录名: a/b"));

        let mut duplicate_name = desktop();
        duplicate_name["reservedNameExemptions"] = json!([
            { "name": "data", "reason": "x" },
            { "name": "data", "reason": "y" }
        ]);
        assert!(error_of(&duplicate_name).contains("name 重复: data"));
    }

    #[test]
    fn reading_manifest_reports_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let message = read_manifest_raw(dir.path()).unwrap_err().to_string();
        assert!(message.contains("找不到应用清单"), "{message}");
    }

    #[test]
    fn reading_manifest_reports_parse_failure() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(MANIFEST_FILE_NAME), "{ not json").unwrap();
        let message = read_manifest_raw(dir.path()).unwrap_err().to_string();
        assert!(message.contains("解析应用清单失败"), "{message}");
    }

    #[test]
    fn protocol_dir_prefers_nested_directory() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(locate_protocol_dir(dir.path()).unwrap(), dir.path());

        fs::write(dir.path().join(MANIFEST_FILE_NAME), "{}").unwrap();
        assert_eq!(locate_protocol_dir(dir.path()).unwrap(), dir.path());

        let nested = dir.path().join(".fast-window-dev-protocol");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join(MANIFEST_FILE_NAME), "{}").unwrap();
        assert_eq!(locate_protocol_dir(dir.path()).unwrap(), nested);
    }

    #[test]
    fn load_manifest_facts_reads_from_protocol_dir() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILE_NAME),
            serde_json::to_string(&desktop()).unwrap(),
        )
        .unwrap();
        let facts = load_manifest_facts(dir.path()).unwrap();
        assert_eq!(facts.id, "sample-app");
        assert_eq!(facts.app_type, APP_TYPE_DESKTOP);
    }

    #[test]
    fn reserved_name_lookup_is_exact() {
        let exemptions = parse_reserved_name_exemptions(Some(&json!([
            { "name": "data", "reason": "Flutter 运行资源目录" }
        ])))
        .unwrap();
        assert!(is_reserved_name_exempted(&exemptions, "data"));
        assert!(!is_reserved_name_exempted(&exemptions, "Data"));
        assert!(!is_reserved_name_exempted(&[], "data"));
        assert!(parse_reserved_name_exemptions(None).unwrap().is_empty());
        assert!(parse_reserved_name_exemptions(Some(&Value::Null))
            .unwrap()
            .is_empty());
    }
}
