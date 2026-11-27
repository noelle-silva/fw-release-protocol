# T01 — Crate Scaffold, Common Utilities, Manifest, Deps & Catalog (`fw-release-protocol`)

## Objective
Initialize the `fw-release-protocol` Rust crate and implement its core FastWindow domain modules (`error.rs`, `common.rs`, `manifest.rs`, `deps.rs`, `catalog.rs`) with 100% parity with the reference JS files in `E:\eucli-project\fast-window-series\fast-window-dev-space\fast-window\.fast-window-dev-protocol`, plus compile-ready stubs for `packager.rs`, `verify.rs`, `config.rs`, `runner.rs`, and `cli.rs` so `T02` and `T03` can run in parallel with zero merge conflicts.

Read `docs/ARCHITECTURE.md` and inspect the reference JS files in the `--add-dir` directory (especially `modules/fast-window-dev-app-manifest.mjs`, `modules/fast-window-dev-store-common.mjs`, `modules/fast-window-dev-dependency-parity.mjs`, `modules/fast-window-dev-store-catalog.mjs`, `tests/app-manifest.test.mjs`, `tests/dependency-parity.test.mjs`) before writing code.

## Files to Create

### 1. `Cargo.toml`
- `[package]`
  - `name = "fw-release-protocol"`
  - `version = "0.1.0"`
  - `edition = "2021"`
- `[[bin]]`
  - `name = "fw-release-protocol"`
  - `path = "src/main.rs"`
- `[dependencies]`
  - `clap = { version = "4", features = ["derive"] }`
  - `serde = { version = "1", features = ["derive"] }`
  - `serde_json = "1"`
  - `toml = "0.8"`
  - `thiserror = "2"`
  - `sha2 = "0.10"`
  - `hex = "0.4"`
  - `base64 = "0.22"`
  - `zip = { version = "2", default-features = false, features = ["deflate"] }`
  - `time = { version = "0.3", features = ["formatting"] }`
  - `tempfile = "3"`
  (Notice: **NO `dirs` crate!**)

### 2. `src/error.rs`
`pub type Result<T> = std::result::Result<T, FwReleaseError>;`
`#[derive(Debug, thiserror::Error)] pub enum FwReleaseError`:
- `Validation(String)`
- `Config(String)`
- `Manifest(String)`
- `Catalog(String)`
- `Package(String)`
- `Verification(String)`
- `Runner(String)`
- `ExeDirNotFound` (`"cannot determine executable directory for portable config"`)
- `Io { context: String, #[source] source: std::io::Error }`

### 3. `src/common.rs` (FULL IMPLEMENTATION + TESTS)
- `CATALOG_ICON_MAX_DATA_URL_LEN: usize = 200_000`
- `STORE_ICON_DIR: &str = "assets"`
- `CatalogIcon { #[serde(rename = "type")] pub icon_type: String, #[serde(rename = "dataUrl")] pub data_url: String }`
- `ArtifactFacts { pub path: PathBuf, pub file_name: String, pub size_bytes: u64, pub sha256: String }`
- Functions: `is_safe_id`, `parse_semver_strict`, `compare_semver_strict`, `normalize_relative_path`, `store_icon_package_path`, `sha256_file_hex`, `read_version`, `build_catalog_icon`, `artifact_facts`, `now_rfc3339_utc`, `resolve_executable_in_path` (with testable `resolve_executable_in_dirs`, probing `.exe` -> `.cmd` -> `.bat` -> bare on Windows).

### 4. `src/manifest.rs` (FULL IMPLEMENTATION + PORTED TESTS)
Exact parity with `modules/fast-window-dev-app-manifest.mjs`:
- `MANIFEST_FILE_NAME = "fw-app.json"`, `APP_TYPE_DESKTOP = "desktop-app"`, `APP_TYPE_SERVICE = "service-app"`
- `AppCommand { pub id: String, pub title: String }`
- `ReservedNameExemption { pub name: String, pub reason: String }`
- `ManifestFacts { pub app_type: String, pub id: String, pub name: String, pub description: String, pub version_source: String, pub executable: String, pub icon: String, pub service: Option<serde_json::Value>, pub commands: Vec<AppCommand>, pub reserved_name_exemptions: Vec<ReservedNameExemption> }`
- `locate_protocol_dir(app_dir: &Path) -> Result<PathBuf>` (prefers `.fast-window-dev-protocol/fw-app.json`, falls back to `<app_dir>/fw-app.json`)
- `read_manifest_raw(protocol_dir: &Path) -> Result<serde_json::Value>`
- `parse_reserved_name_exemptions`, `is_reserved_name_exempted`, `parse_manifest_facts`, `load_manifest_facts`
- Port ALL test cases from `tests/app-manifest.test.mjs`.

### 5. `src/deps.rs` (FULL IMPLEMENTATION + PORTED TESTS)
Exact parity with `modules/fast-window-dev-dependency-parity.mjs`:
- `DepEntryStatus { Ok, Loose, Drift, Unbound }`
- `DepEntry { pub package_name: String, pub crate_name: String, pub crate_version: String, pub declared_range: String, pub installed_version: String, pub status: DepEntryStatus, pub suggested_range: Option<String> }`
- `AppDepStatus { Ok, Loose, Failing, Skipped, Unavailable }`
- `AppDepReport { pub app_name: String, pub app_dir: String, pub status: AppDepStatus, pub detail: String, pub entries: Vec<DepEntry> }`
- `crate_name_for_npm_package`, `minor_of`, `range_crosses_minor`, `read_crate_versions`, `inspect_app_deps`
- Port ALL test cases from `tests/dependency-parity.test.mjs`.

### 6. `src/catalog.rs` (FULL IMPLEMENTATION + TESTS)
- `pub fn assert_fw_catalog_shape(catalog: &serde_json::Value) -> Result<()>` (`catalogVersion == 2`, `apps` array, `plugins` array)
- `pub fn build_fw_catalog_entry(manifest: &ManifestFacts, version: &str, icon: &CatalogIcon) -> serde_json::Value`:
  - Returns JSON object matching FastWindow v2 store catalog schema with placeholders for `eucli-release`:
    ```json
    {
      "type": manifest.app_type,
      "id": manifest.id,
      "name": manifest.name,
      "description": manifest.description,
      "version": version,
      "icon": icon,
      "platforms": {
        "windows": {
          "downloadUrl": "{{downloadUrl}}",
          "sha256": "{{sha256}}",
          "sizeBytes": "{{sizeBytes}}"
        }
      },
      "commands": manifest.commands
    }
    ```
- Unit tests verifying `assert_fw_catalog_shape` and `build_fw_catalog_entry` output shape for desktop & service apps.

### 7. Compile-Ready Stubs for Parallel Phase 2 (`T02` & `T03`)
- `src/lib.rs` exporting `catalog`, `cli`, `common`, `config`, `deps`, `error`, `manifest`, `packager`, `runner`, `verify`.
- `src/main.rs` calling `std::process::exit(fw_release_protocol::cli::run_from_args(std::env::args_os()));`.
- `src/packager.rs` stub:
  - `PackageForm { Archive, Exploded }`
  - `PackResult { pub path: PathBuf, pub name: String, pub sha256: Option<String>, pub size_bytes: Option<u64> }` (`Serialize`, `camelCase`)
  - `unpack_zip_safe`, `pack_zip_dir`, `overlay_copy_tree`, `pack_store_package` (`todo!()`)
- `src/verify.rs` stub:
  - `VerifyCheck { pub name: String, pub ok: bool, #[serde(skip_serializing_if = "Option::is_none")] pub detail: Option<String> }`
  - `CatalogCheckResult { pub id: String, pub version: String, pub sha256: String, #[serde(rename = "downloadUrl")] pub download_url: String }`
  - `VerifyResult { #[serde(rename = "appId")] pub app_id: String, pub version: String, pub artifact: ArtifactFacts, pub checks: Vec<VerifyCheck>, pub catalog: Option<CatalogCheckResult> }`
  - `latest_artifact_in_dist`, `verify_store_package` (`todo!()`)
- `src/config.rs` stub:
  - `FwConfig { #[serde(default = "default_target")] pub default_target: String, #[serde(default)] pub eucli_release_bin: Option<String>, #[serde(default)] pub eucli_run_bin: Option<String> }`
  - `resolve_config_path`, `load_config`, `save_config` (`todo!()`)
- `src/runner.rs` stub:
  - `ReleasePublishRequest { pub release_bin: String, pub release_config: Option<PathBuf>, pub target: String, pub id: String, pub version: String, pub asset: PathBuf, pub entry_json_path: PathBuf, pub force: bool, pub dry_run: bool }`
  - `ReleaseUnpublishRequest { pub release_bin: String, pub release_config: Option<PathBuf>, pub target: String, pub id: String, pub dry_run: bool }`
  - `EucliRunClient` trait (`resolve_app_dir`, `list_apps_json`) + `CliEucliRunClient`
  - `EucliReleaseClient` trait (`publish`, `unpublish`) + `CliEucliReleaseClient`
- `src/cli.rs` stub: `pub fn run_from_args<I, T>(args: I) -> i32 ...` returning 0.

## Verification
```powershell
cargo fmt --check
cargo test
cargo clippy --all-targets -- -D warnings
```
All 3 commands MUST pass with zero warnings.

## Git Commit
Stage `Cargo.toml`, `Cargo.lock`, and `src/`, commit with message:
`feat: scaffold fw-release-protocol with domain validators and stubs`
