# T02 — Implement Store Packager & Offline Verifier (`fw-release-protocol`)

## Objective
Implement `src/packager.rs` and `src/verify.rs` completely according to `docs/ARCHITECTURE.md` and the exact signatures already declared in those files, reusing `crate::manifest::locate_protocol_dir`, `crate::manifest::load_manifest_facts`, and `crate::manifest::is_reserved_name_exempted` (single source of truth!).

Inspect `E:\eucli-project\fast-window-series\fast-window-dev-space\fast-window\.fast-window-dev-protocol\tests\store-ops.test.mjs` and `modules/fast-window-dev-verify.mjs` for 100% parity.

## Scope
**ONLY edit `src/packager.rs` and `src/verify.rs`.** Do NOT modify any other file.

## Functional Requirements

### Part A: `src/packager.rs`
1. **`unpack_zip_safe(archive_path: &Path, target_dir: &Path) -> Result<()>`**
   - Reject absolute paths, Windows drive prefixes (`C:`), and `..` traversal (`enclosed_name()` + explicit check).
   - Extract directories & files safely.
2. **`pack_zip_dir(source_dir: &Path, target_path: &Path) -> Result<()>`**
   - Recursively collect files, sort by forward-slash relative path ascending, write Deflate ZIP deterministically.
3. **`overlay_copy_tree(source_dir: &Path, target_dir: &Path) -> Result<()>`**
   - Reject non-directory existing `target_dir`; recursively copy overwriting matching files while preserving unrelated existing files/dirs.
4. **`pack_store_package(app_dir: &Path, raw_zip: &Path, form: PackageForm, out_dir: Option<&Path>) -> Result<PackResult>`**
   - Use `manifest::locate_protocol_dir(app_dir)?` and `manifest::load_manifest_facts(&protocol_dir)?`.
   - Use `common::read_version(app_dir, &manifest.version_source)?`.
   - Verify `<app_dir>/<manifest.icon>` exists and is a file.
   - Resolve `out_dir`: if `Some(d)` resolve relative to `protocol_dir` (or verbatim if absolute); else `protocol_dir.join("dist")`.
   - Unpack `raw_zip` into `tempfile::tempdir()`, copy icon to `assets/<basename>`, write store `fw-app.json` (with concrete `version`, `package.icon = "assets/<basename>"`, omitting `versionSource` and `reservedNameExemptions`, omitting `commands` if empty, preserving `service` if present).
   - Output `Exploded` (overlay into `out_dir`) or `Archive` (pack zip to `out_dir/<raw_zip_name>` + compute `sha256` & `size_bytes`).

### Part B: `src/verify.rs`
1. **`latest_artifact_in_dist(protocol_dir: &Path) -> Result<PathBuf>`**
   - Inspect `<protocol_dir>/dist`, ignore hidden (`'.'` prefix) and directories, pick most recently modified file (tie-break filename ascending).
2. **`verify_store_package(app_dir: &Path, zip_path: Option<&Path>, catalog_path: Option<&Path>) -> Result<VerifyResult>`**
   - Use `manifest::locate_protocol_dir` + `manifest::load_manifest_facts` + `common::read_version`.
   - Resolve zip (`zip_path` or `latest_artifact_in_dist(&protocol_dir)?`) + `common::artifact_facts`.
   - Unpack safely to `tempfile::tempdir()`.
   - Run all 5 checks:
     1. `packaged-manifest`: compare `type`, `id`, `name`, `description`, normalized `commands` (absent/`null` == `[]`), `service`, `package.windowsExecutable`, `package.icon == common::store_icon_package_path(&manifest.icon)`, and `version`.
     2. `icon`: packaged icon exists and `size > 0`.
     3. `windows-executable`: packaged exe exists.
     4. `no-reserved-data-dir`: reject `<temp_dir>/data` unless `manifest::is_reserved_name_exempted(&manifest.reserved_name_exemptions, "data")`.
     5. `catalog-entry` (if `catalog_path` is `Some`): validate shape via `crate::catalog::assert_fw_catalog_shape`, locate `apps` entry by `manifest.id`, verify `version` and case-insensitive `platforms.windows.sha256`.

## Unit Tests Required
Port all packaging and verification tests from `store-ops.test.mjs`.

## Verification
```powershell
cargo fmt --check
cargo test packager
cargo test verify
cargo clippy --all-targets -- -D warnings
```
All 4 commands MUST pass with zero warnings.

## Git Commit
Stage `src/packager.rs` and `src/verify.rs`, commit with message:
`feat(packager,verify): implement store packager and offline verifier`
