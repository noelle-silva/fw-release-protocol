//! Store package construction: safe unpacking, deterministic ZIP output,
//! exploded overlays and the `pack_store_package` pipeline.

use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{json, Map, Value};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

use crate::common::{read_version, sha256_file_hex, store_icon_package_path};
use crate::error::{FwReleaseError, Result};
use crate::manifest::{self, ManifestFacts};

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
pub fn unpack_zip_safe(archive_path: &Path, target_dir: &Path) -> Result<()> {
    let archive_file = fs::File::open(archive_path).map_err(|error| {
        FwReleaseError::io(format!("打开成品包失败：{}", archive_path.display()), error)
    })?;
    let mut archive = ZipArchive::new(archive_file)
        .map_err(|error| FwReleaseError::Package(format!("成品包结构损坏：{error}")))?;
    fs::create_dir_all(target_dir).map_err(|error| {
        FwReleaseError::io(format!("创建解包目录失败：{}", target_dir.display()), error)
    })?;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| FwReleaseError::Package(format!("读取成品包条目失败：{error}")))?;
        // `enclosed_name` rejects absolute paths, drive prefixes and escaping
        // `..` components before the explicit segment check below adds a
        // deeper defense (null bytes, backslash-separated traversal).
        if entry.enclosed_name().is_none() {
            return Err(unsafe_entry_error(entry.name()));
        }
        let relative = match safe_relative_entry_path(entry.name())? {
            Some(relative) => relative,
            None => continue,
        };
        let destination = target_dir.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(&destination).map_err(|error| {
                FwReleaseError::io(
                    format!("创建解包目录失败：{}", destination.display()),
                    error,
                )
            })?;
            continue;
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                FwReleaseError::io(format!("创建解包目录失败：{}", parent.display()), error)
            })?;
        }
        let mut output = fs::File::create(&destination).map_err(|error| {
            FwReleaseError::io(
                format!("写入成品文件失败：{}", destination.display()),
                error,
            )
        })?;
        io::copy(&mut entry, &mut output).map_err(|error| {
            FwReleaseError::io(
                format!("写入成品文件失败：{}", destination.display()),
                error,
            )
        })?;
    }
    Ok(())
}

/// Convert a raw ZIP entry name into a safe relative path.
///
/// `Ok(None)` means the entry only names the archive root and should be
/// skipped. Absolute paths, Windows drive prefixes and any `..` segment are
/// rejected before anything touches the filesystem.
fn safe_relative_entry_path(raw_name: &str) -> Result<Option<PathBuf>> {
    if raw_name.contains('\0') {
        return Err(unsafe_entry_error(raw_name));
    }
    let normalized = raw_name.replace('\\', "/");
    if normalized.is_empty() || normalized == "." {
        return Ok(None);
    }
    if normalized.starts_with('/') || has_windows_drive_prefix(&normalized) {
        return Err(unsafe_entry_error(raw_name));
    }
    let mut relative = PathBuf::new();
    for segment in normalized.split('/') {
        match segment {
            "" | "." => continue,
            ".." => return Err(unsafe_entry_error(raw_name)),
            segment => relative.push(segment),
        }
    }
    if relative.as_os_str().is_empty() {
        return Ok(None);
    }
    Ok(Some(relative))
}

fn unsafe_entry_error(raw_name: &str) -> FwReleaseError {
    FwReleaseError::Package(format!("成品包含不安全路径：{raw_name}"))
}

fn has_windows_drive_prefix(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Pack `source_dir` into a deterministic Deflate ZIP at `target_path`.
///
/// Files are collected recursively and written in ascending forward-slash
/// relative-path order with the fixed DOS epoch timestamp, so identical input
/// trees always produce identical archive bytes.
pub fn pack_zip_dir(source_dir: &Path, target_path: &Path) -> Result<()> {
    let files = collect_files(source_dir)?;
    let target_file = fs::File::create(target_path).map_err(|error| {
        FwReleaseError::io(format!("创建商店包失败：{}", target_path.display()), error)
    })?;
    let mut writer = ZipWriter::new(BufWriter::new(target_file));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(DateTime::default())
        .unix_permissions(0o644);
    for (relative, absolute) in files {
        writer
            .start_file(relative.as_str(), options)
            .map_err(|error| FwReleaseError::Package(format!("创建商店包失败：{error}")))?;
        let mut input = fs::File::open(&absolute).map_err(|error| {
            FwReleaseError::io(format!("读取成品文件失败：{}", absolute.display()), error)
        })?;
        io::copy(&mut input, &mut writer)
            .map_err(|error| FwReleaseError::Package(format!("创建商店包失败：{error}")))?;
    }
    let mut buffered = writer
        .finish()
        .map_err(|error| FwReleaseError::Package(format!("创建商店包失败：{error}")))?;
    buffered.flush().map_err(|error| {
        FwReleaseError::io(format!("写入商店包失败：{}", target_path.display()), error)
    })?;
    Ok(())
}

/// Collect `(forward-slash relative path, absolute path)` pairs for every file
/// under `source_dir`, sorted ascending by relative path.
fn collect_files(source_dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    let mut pending = vec![source_dir.to_path_buf()];
    while let Some(current_dir) = pending.pop() {
        let entries = fs::read_dir(&current_dir).map_err(|error| {
            FwReleaseError::io(format!("读取目录失败：{}", current_dir.display()), error)
        })?;
        for entry in entries {
            let entry = entry.map_err(|error| {
                FwReleaseError::io(format!("读取目录失败：{}", current_dir.display()), error)
            })?;
            let file_type = entry.file_type().map_err(|error| {
                FwReleaseError::io(
                    format!("读取文件类型失败：{}", entry.path().display()),
                    error,
                )
            })?;
            if file_type.is_dir() {
                pending.push(entry.path());
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let path = entry.path();
            let relative = path
                .strip_prefix(source_dir)
                .map_err(|error| FwReleaseError::Package(format!("解析相对路径失败：{error}")))?
                .components()
                .map(|component| component.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            files.push((relative, path));
        }
    }
    files.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(files)
}

/// Copy `source_dir` over `target_dir`, preserving unrelated existing entries.
pub fn overlay_copy_tree(source_dir: &Path, target_dir: &Path) -> Result<()> {
    if target_dir.exists() && !target_dir.is_dir() {
        return Err(FwReleaseError::Package(format!(
            "散装商店包落点不是目录：{}",
            target_dir.display()
        )));
    }
    fs::create_dir_all(target_dir).map_err(|error| {
        FwReleaseError::io(
            format!("创建散装商店包落点失败：{}", target_dir.display()),
            error,
        )
    })?;
    let entries = fs::read_dir(source_dir).map_err(|error| {
        FwReleaseError::io(format!("读取目录失败：{}", source_dir.display()), error)
    })?;
    let mut entries = entries.collect::<io::Result<Vec<_>>>().map_err(|error| {
        FwReleaseError::io(format!("读取目录失败：{}", source_dir.display()), error)
    })?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let source = entry.path();
        let target = target_dir.join(entry.file_name());
        let file_type = entry.file_type().map_err(|error| {
            FwReleaseError::io(format!("读取文件类型失败：{}", source.display()), error)
        })?;
        if file_type.is_dir() {
            overlay_copy_tree(&source, &target)?;
        } else if file_type.is_file() {
            fs::copy(&source, &target).map_err(|error| {
                FwReleaseError::io(format!("写入散装商店包失败：{}", target.display()), error)
            })?;
        }
    }
    Ok(())
}

/// Turn a raw packaged artifact into a FastWindow store package.
pub fn pack_store_package(
    app_dir: &Path,
    raw_zip: &Path,
    form: PackageForm,
    out_dir: &Path,
) -> Result<PackResult> {
    let protocol_dir = manifest::locate_protocol_dir(app_dir)?;
    let facts = manifest::load_manifest_facts(&protocol_dir)?;
    let version = read_version(app_dir, &facts.version_source)?;

    let icon_source = app_dir.join(&facts.icon);
    let icon_is_file = fs::metadata(&icon_source).is_ok_and(|metadata| metadata.is_file());
    if !icon_is_file {
        return Err(FwReleaseError::Package(format!(
            "图标文件不存在：{}",
            facts.icon
        )));
    }

    let output_dir = resolve_output_dir(out_dir)?;
    let temp_dir =
        tempfile::tempdir().map_err(|error| FwReleaseError::io("创建临时目录失败", error))?;
    unpack_zip_safe(raw_zip, temp_dir.path())?;

    let icon_target = store_icon_package_path(&facts.icon);
    let icon_destination = temp_dir.path().join(&icon_target);
    if let Some(parent) = icon_destination.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            FwReleaseError::io(format!("创建图标目录失败：{}", parent.display()), error)
        })?;
    }
    fs::copy(&icon_source, &icon_destination)
        .map_err(|error| FwReleaseError::io(format!("写入图标文件失败：{icon_target}"), error))?;
    write_store_manifest(temp_dir.path(), &facts, &version, &icon_target)?;

    match form {
        PackageForm::Exploded => {
            overlay_copy_tree(temp_dir.path(), &output_dir)?;
            Ok(PackResult {
                name: output_name(&output_dir),
                path: output_dir,
                sha256: None,
                size_bytes: None,
            })
        }
        PackageForm::Archive => {
            fs::create_dir_all(&output_dir).map_err(|error| {
                FwReleaseError::io(
                    format!("创建商店包产出目录失败：{}", output_dir.display()),
                    error,
                )
            })?;
            let raw_name = raw_zip.file_name().ok_or_else(|| {
                FwReleaseError::Package(format!("成品路径缺少文件名：{}", raw_zip.display()))
            })?;
            let target_path = output_dir.join(raw_name);
            pack_zip_dir(temp_dir.path(), &target_path)?;
            let metadata = fs::metadata(&target_path).map_err(|error| {
                FwReleaseError::io(format!("读取商店包失败：{}", target_path.display()), error)
            })?;
            Ok(PackResult {
                sha256: Some(sha256_file_hex(&target_path)?),
                path: target_path,
                name: raw_name.to_string_lossy().into_owned(),
                size_bytes: Some(metadata.len()),
            })
        }
    }
}

/// Resolve the package output directory as an absolute, lexically normalized
/// path: absolute values are used verbatim and relative values resolve against
/// the current working directory (never against the protocol source tree).
fn resolve_output_dir(out_dir: &Path) -> Result<PathBuf> {
    let candidate = if out_dir.is_absolute() {
        out_dir.to_path_buf()
    } else {
        let current_dir = std::env::current_dir()
            .map_err(|error| FwReleaseError::io("获取当前工作目录失败", error))?;
        current_dir.join(out_dir)
    };
    std::path::absolute(&candidate).map_err(|error| {
        FwReleaseError::io(
            format!("解析商店包产出目录失败：{}", candidate.display()),
            error,
        )
    })
}

fn write_store_manifest(
    package_root: &Path,
    facts: &ManifestFacts,
    version: &str,
    icon_package_path: &str,
) -> Result<()> {
    let mut store_manifest = Map::new();
    store_manifest.insert("type".to_string(), json!(facts.app_type));
    store_manifest.insert("id".to_string(), json!(facts.id));
    store_manifest.insert("name".to_string(), json!(facts.name));
    store_manifest.insert("description".to_string(), json!(facts.description));
    store_manifest.insert("version".to_string(), json!(version));
    store_manifest.insert(
        "package".to_string(),
        json!({
            "windowsExecutable": facts.executable,
            "icon": icon_package_path,
        }),
    );
    if let Some(service) = &facts.service {
        store_manifest.insert("service".to_string(), service.clone());
    }
    if !facts.commands.is_empty() {
        let commands = serde_json::to_value(&facts.commands)
            .map_err(|error| FwReleaseError::Package(format!("序列化商店清单失败：{error}")))?;
        store_manifest.insert("commands".to_string(), commands);
    }
    let manifest_path = package_root.join(manifest::MANIFEST_FILE_NAME);
    let payload = Value::Object(store_manifest);
    let text = serde_json::to_string_pretty(&payload)
        .map_err(|error| FwReleaseError::Package(format!("序列化商店清单失败：{error}")))?;
    fs::write(&manifest_path, format!("{text}\n")).map_err(|error| {
        FwReleaseError::io(
            format!("写入 fw-app.json 失败：{}", manifest_path.display()),
            error,
        )
    })?;
    Ok(())
}

fn output_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn write_json(path: &Path, value: &Value) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(
            path,
            format!("{}\n", serde_json::to_string_pretty(value).unwrap()),
        )
        .unwrap();
    }

    fn read_json(path: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    fn write_zip_with_entry(path: &Path, entry_name: &str) {
        let file = fs::File::create(path).unwrap();
        let mut writer = ZipWriter::new(file);
        writer
            .start_file(entry_name, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"evil").unwrap();
        writer.finish().unwrap();
    }

    struct PackFixture {
        _root: tempfile::TempDir,
        app_dir: PathBuf,
        protocol_dir: PathBuf,
        base_zip: PathBuf,
        out_dir: PathBuf,
    }

    fn pack_fixture() -> PackFixture {
        let root = tempfile::tempdir().unwrap();
        let app_dir = root.path().join("app");
        fs::create_dir_all(&app_dir).unwrap();
        let protocol_dir = app_dir.join(".fast-window-dev-protocol");
        fs::create_dir_all(&protocol_dir).unwrap();
        fs::write(app_dir.join("release.json"), r#"{ "version": "2.3.4" }"#).unwrap();
        fs::create_dir_all(protocol_dir.join("assets")).unwrap();
        fs::write(
            protocol_dir.join("assets/icon.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>",
        )
        .unwrap();
        write_json(
            &protocol_dir.join("fw-app.json"),
            &json!({
                "type": "service-app",
                "id": "sample-app",
                "name": "sample-app",
                "description": "样例应用",
                "versionSource": "release.json",
                "package": {
                    "windowsExecutable": "sample-app.exe",
                    "icon": ".fast-window-dev-protocol/assets/icon.svg",
                },
                "service": {
                    "ready": { "type": "log", "match": "is ready" },
                    "stop": { "type": "terminate" },
                },
                "commands": [{ "id": "open", "title": "打开" }],
            }),
        );

        let base_dir = app_dir.join("base");
        fs::create_dir_all(&base_dir).unwrap();
        fs::write(base_dir.join("sample-app.exe"), "fake-exe").unwrap();
        fs::write(base_dir.join("README.md"), "# readme").unwrap();
        let base_zip = app_dir.join("sample-app_2.3.4_windows-x64.zip");
        pack_zip_dir(&base_dir, &base_zip).unwrap();

        // The default store output lives outside the application source tree.
        let out_dir = root.path().join("store-out");

        PackFixture {
            _root: root,
            app_dir,
            protocol_dir,
            base_zip,
            out_dir,
        }
    }

    /// Snapshot every path under `root`: directories contribute their path,
    /// regular files additionally contribute their modification time. Windows
    /// updates directory mtimes lazily (flushed only when the OS gets to it),
    /// so directory timestamps cannot witness "untouched"; file timestamps can.
    fn snapshot_tree(root: &Path) -> Vec<(PathBuf, Option<SystemTime>)> {
        let mut snapshot: Vec<(PathBuf, Option<SystemTime>)> = Vec::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(current) = pending.pop() {
            let entries = fs::read_dir(&current).unwrap();
            for entry in entries {
                let entry = entry.unwrap();
                let path = entry.path();
                let file_type = entry.file_type().unwrap();
                let modified = if file_type.is_dir() {
                    pending.push(path.clone());
                    None
                } else {
                    entry.metadata().unwrap().modified().ok()
                };
                snapshot.push((path, modified));
            }
        }
        snapshot.sort_by(|left, right| left.0.cmp(&right.0));
        snapshot
    }

    #[test]
    fn archive_form_writes_store_package_with_manifest_and_icon() {
        let fixture = pack_fixture();
        let result = pack_store_package(
            &fixture.app_dir,
            &fixture.base_zip,
            PackageForm::Archive,
            &fixture.out_dir,
        )
        .unwrap();

        let expected_path = fixture.out_dir.join("sample-app_2.3.4_windows-x64.zip");
        assert_eq!(result.path, std::path::absolute(&expected_path).unwrap());
        assert_eq!(result.name, "sample-app_2.3.4_windows-x64.zip");
        let expected_sha = sha256_file_hex(&result.path).unwrap();
        assert_eq!(result.sha256.as_deref(), Some(expected_sha.as_str()));
        assert_eq!(
            result.size_bytes,
            Some(fs::metadata(&result.path).unwrap().len())
        );

        let inspect = tempfile::tempdir().unwrap();
        unpack_zip_safe(&result.path, inspect.path()).unwrap();
        let manifest = read_json(&inspect.path().join("fw-app.json"));
        assert_eq!(manifest["type"], json!("service-app"));
        assert_eq!(manifest["id"], json!("sample-app"));
        assert_eq!(manifest["name"], json!("sample-app"));
        assert_eq!(manifest["version"], json!("2.3.4"));
        assert_eq!(manifest["description"], json!("样例应用"));
        assert_eq!(
            manifest["package"],
            json!({
                "windowsExecutable": "sample-app.exe",
                "icon": "assets/icon.svg",
            })
        );
        assert_eq!(
            manifest["service"],
            json!({
                "ready": { "type": "log", "match": "is ready" },
                "stop": { "type": "terminate" },
            })
        );
        assert_eq!(
            manifest["commands"],
            json!([{ "id": "open", "title": "打开" }])
        );
        assert!(manifest.get("versionSource").is_none());
        assert!(manifest.get("reservedNameExemptions").is_none());
        assert!(inspect.path().join("sample-app.exe").is_file());
        assert!(inspect.path().join("README.md").is_file());
        assert!(fs::read_to_string(inspect.path().join("assets/icon.svg"))
            .unwrap()
            .contains("<svg"));
    }

    #[test]
    fn relative_out_dir_resolves_against_current_dir() {
        let current_dir = std::env::current_dir().unwrap();
        let expected = std::path::absolute(current_dir.join("relative/pkgs")).unwrap();
        assert_eq!(
            resolve_output_dir(Path::new("relative/pkgs")).unwrap(),
            expected
        );
    }

    #[test]
    fn absolute_out_dir_resolves_verbatim() {
        let dir = tempfile::tempdir().unwrap();
        let absolute = dir.path().join("absolute-out");
        assert_eq!(
            resolve_output_dir(&absolute).unwrap(),
            std::path::absolute(&absolute).unwrap()
        );
    }

    #[test]
    fn absolute_out_dir_is_used_verbatim() {
        let fixture = pack_fixture();
        let result = pack_store_package(
            &fixture.app_dir,
            &fixture.base_zip,
            PackageForm::Archive,
            &fixture.out_dir,
        )
        .unwrap();

        let expected =
            std::path::absolute(fixture.out_dir.join("sample-app_2.3.4_windows-x64.zip")).unwrap();
        assert_eq!(result.path, expected);
        assert!(result.path.is_file());
    }

    #[test]
    fn pack_never_writes_into_app_dir_or_protocol_dir() {
        let fixture = pack_fixture();
        let before = snapshot_tree(fixture._root.path());

        let archived = pack_store_package(
            &fixture.app_dir,
            &fixture.base_zip,
            PackageForm::Archive,
            &fixture.out_dir,
        )
        .unwrap();
        let exploded_out = fixture.out_dir.join("exploded");
        let exploded = pack_store_package(
            &fixture.app_dir,
            &fixture.base_zip,
            PackageForm::Exploded,
            &exploded_out,
        )
        .unwrap();

        assert!(archived
            .path
            .starts_with(std::path::absolute(&fixture.out_dir).unwrap()));
        assert!(exploded
            .path
            .starts_with(std::path::absolute(&fixture.out_dir).unwrap()));
        assert!(!fixture.app_dir.join("dist").exists());
        assert!(!fixture.protocol_dir.join("dist").exists());

        // Only the external output root may gain entries; every pre-existing
        // path under the fixture root keeps its exact modification state.
        let after = snapshot_tree(fixture._root.path());
        let outside_output: Vec<_> = after
            .iter()
            .filter(|(path, _)| !path.starts_with(&fixture.out_dir))
            .cloned()
            .collect();
        assert_eq!(before, outside_output);
    }

    #[test]
    fn exploded_form_overlays_and_preserves_unrelated_entries() {
        let fixture = pack_fixture();
        let instance_dir = fixture.out_dir.join("instance");
        fs::create_dir_all(instance_dir.join("data")).unwrap();
        fs::write(instance_dir.join("data/keep.txt"), "keep").unwrap();
        fs::write(instance_dir.join("sample-app.exe"), "old-exe").unwrap();

        let result = pack_store_package(
            &fixture.app_dir,
            &fixture.base_zip,
            PackageForm::Exploded,
            &instance_dir,
        )
        .unwrap();

        assert_eq!(result.path, std::path::absolute(&instance_dir).unwrap());
        assert_eq!(result.name, "instance");
        assert_eq!(result.sha256, None);
        assert_eq!(result.size_bytes, None);
        assert_eq!(
            fs::read_to_string(instance_dir.join("sample-app.exe")).unwrap(),
            "fake-exe"
        );
        assert_eq!(
            fs::read_to_string(instance_dir.join("data/keep.txt")).unwrap(),
            "keep"
        );
        assert!(instance_dir.join("README.md").is_file());
        assert!(fs::read_to_string(instance_dir.join("assets/icon.svg"))
            .unwrap()
            .contains("<svg"));
        let manifest = read_json(&instance_dir.join("fw-app.json"));
        assert_eq!(manifest["version"], json!("2.3.4"));
        assert_eq!(manifest["package"]["icon"], json!("assets/icon.svg"));
        assert!(!fixture.protocol_dir.join("dist").exists());
    }

    #[test]
    fn store_manifest_omits_empty_commands_and_exemptions() {
        let fixture = pack_fixture();
        let manifest_path = fixture.protocol_dir.join("fw-app.json");
        let mut manifest = read_json(&manifest_path);
        manifest["commands"] = json!([]);
        manifest["reservedNameExemptions"] = json!([{ "name": "data", "reason": "运行资源目录" }]);
        write_json(&manifest_path, &manifest);

        let result = pack_store_package(
            &fixture.app_dir,
            &fixture.base_zip,
            PackageForm::Archive,
            &fixture.out_dir,
        )
        .unwrap();
        let inspect = tempfile::tempdir().unwrap();
        unpack_zip_safe(&result.path, inspect.path()).unwrap();
        let packaged = read_json(&inspect.path().join("fw-app.json"));
        assert!(packaged.get("commands").is_none());
        assert!(packaged.get("reservedNameExemptions").is_none());
    }

    #[test]
    fn rejects_missing_source_icon() {
        let fixture = pack_fixture();
        fs::remove_file(fixture.protocol_dir.join("assets/icon.svg")).unwrap();
        let error = pack_store_package(
            &fixture.app_dir,
            &fixture.base_zip,
            PackageForm::Archive,
            &fixture.out_dir,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("图标文件不存在"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn rejects_desktop_manifest_carrying_service() {
        let fixture = pack_fixture();
        write_json(
            &fixture.protocol_dir.join("fw-app.json"),
            &json!({
                "type": "desktop-app",
                "id": "sample-app",
                "name": "sample-app",
                "description": "样例应用",
                "versionSource": "release.json",
                "package": {
                    "windowsExecutable": "sample-app.exe",
                    "icon": ".fast-window-dev-protocol/assets/icon.svg",
                },
                "service": { "stop": { "type": "terminate" } },
            }),
        );
        let error = pack_store_package(
            &fixture.app_dir,
            &fixture.base_zip,
            PackageForm::Archive,
            &fixture.out_dir,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("不允许携带 service 段"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn rejects_missing_source_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let out_dir = tempfile::tempdir().unwrap();
        let error = pack_store_package(
            dir.path(),
            Path::new("whatever.zip"),
            PackageForm::Archive,
            out_dir.path(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("找不到应用清单"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn unpack_rejects_unsafe_entry_paths() {
        let target = tempfile::tempdir().unwrap();
        for entry_name in [
            "../evil.txt",
            "..\\evil.txt",
            "/absolute-evil.txt",
            "C:/drive-evil.txt",
        ] {
            let archive_dir = tempfile::tempdir().unwrap();
            let archive = archive_dir.path().join("evil.zip");
            write_zip_with_entry(&archive, entry_name);
            let error = unpack_zip_safe(&archive, target.path())
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("成品包含不安全路径"),
                "{entry_name}: unexpected error: {error}"
            );
        }
        assert!(!target.path().parent().unwrap().join("evil.txt").exists());
        assert!(!target.path().join("absolute-evil.txt").exists());
    }

    #[test]
    fn unpack_creates_directories_and_files() {
        let dir = tempfile::tempdir().unwrap();
        let archive_path = dir.path().join("safe.zip");
        let file = fs::File::create(&archive_path).unwrap();
        let mut writer = ZipWriter::new(file);
        writer
            .add_directory("nested/", SimpleFileOptions::default())
            .unwrap();
        writer
            .start_file("nested/payload.txt", SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"payload").unwrap();
        writer.finish().unwrap();

        let target = dir.path().join("out");
        unpack_zip_safe(&archive_path, &target).unwrap();
        assert_eq!(
            fs::read_to_string(target.join("nested/payload.txt")).unwrap(),
            "payload"
        );
    }

    #[test]
    fn pack_zip_dir_is_deterministic_and_sorted_by_relative_path() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        fs::create_dir_all(source.join("assets")).unwrap();
        fs::write(source.join("b.txt"), "b").unwrap();
        fs::write(source.join("a.txt"), "a").unwrap();
        fs::write(source.join("assets/logo.txt"), "logo").unwrap();

        let first = dir.path().join("first.zip");
        let second = dir.path().join("second.zip");
        pack_zip_dir(&source, &first).unwrap();
        pack_zip_dir(&source, &second).unwrap();
        assert_eq!(fs::read(&first).unwrap(), fs::read(&second).unwrap());

        let file = fs::File::open(&first).unwrap();
        let mut archive = ZipArchive::new(file).unwrap();
        let mut names = Vec::new();
        for index in 0..archive.len() {
            names.push(archive.by_index(index).unwrap().name().to_string());
        }
        assert_eq!(names, vec!["a.txt", "assets/logo.txt", "b.txt"]);
    }

    #[test]
    fn overlay_copy_tree_rejects_non_directory_target() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("file.txt"), "x").unwrap();
        let target = dir.path().join("target.txt");
        fs::write(&target, "not a directory").unwrap();

        let error = overlay_copy_tree(&source, &target).unwrap_err().to_string();
        assert!(
            error.contains("散装商店包落点不是目录"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn zip_entry_timestamps_are_fixed_regardless_of_source_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("file.txt"), "payload").unwrap();

        let first = dir.path().join("first.zip");
        pack_zip_dir(&source, &first).unwrap();

        // Rewriting the source mtime must not leak into the archive: the fixed
        // DOS epoch timestamp keeps output byte-for-byte reproducible.
        let stale = SystemTime::now()
            .checked_sub(Duration::from_secs(60))
            .unwrap();
        let handle = fs::OpenOptions::new()
            .write(true)
            .open(source.join("file.txt"))
            .unwrap();
        handle.set_modified(stale).unwrap();
        let second = dir.path().join("second.zip");
        pack_zip_dir(&source, &second).unwrap();
        assert_eq!(fs::read(&first).unwrap(), fs::read(&second).unwrap());

        let file = fs::File::open(&first).unwrap();
        let mut archive = ZipArchive::new(file).unwrap();
        let entry = archive.by_index(0).unwrap();
        assert_eq!(entry.last_modified(), Some(DateTime::default()));
    }
}
