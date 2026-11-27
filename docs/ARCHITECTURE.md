# `fw-release-protocol` Architecture & Specification

`fw-release-protocol` is the standalone, FastWindow-specific release & packaging CLI tool. It owns all FastWindow app-store domain rules (`fw-app.json` strict schema, store ZIP/exploded packaging, offline store package verification, Tauri frontend/Rust crate dependency parity checking, and FastWindow v2 catalog entry formatting), and delegates actual GitHub Release + catalog index transactions to the generic **`eucli-release`** CLI (and app directory lookup to **`eucli-run`**).

It contains **ZERO** GitHub API calls, tokens, or `gh` CLI logic.

---

## 1. Binary & Crate Identity

- Package name: `fw-release-protocol`
- Binary name: `fw-release-protocol` (Windows: `fw-release-protocol.exe`)
- Rust edition: `2021`
- Dependencies: `clap` (derive), `serde` (derive), `serde_json`, `toml`, `thiserror`, `sha2`, `hex`, `base64`, `zip` (`deflate`), `time` (`formatting`), `tempfile`
- **NO `dirs` crate** (pure portable mode only).

---

## 2. Pure Portable Configuration (`config.toml`)

- Priority 1: Explicit CLI flag `--config <PATH>`
- Priority 2: `<dir_of_current_exe>/config.toml` (via `std::env::current_exe()?.parent()`)

```toml
default_target = "fast-window"
# Optional explicit paths; when omitted, resolves via PATH (including Windows .exe/.cmd/.bat shims)
eucli_release_bin = "eucli-release"
eucli_run_bin = "eucli-run"
```

---

## 3. Domain Modules

1. **`src/common.rs`**:
   - `is_safe_id` (`^[A-Za-z0-9_-]+$`), `parse_semver_strict` (3 segments, no leading zero), `compare_semver_strict`, `normalize_relative_path`, `store_icon_package_path` (`assets/<basename>`), `sha256_file_hex`, `read_version` (from `versionSource`), `build_catalog_icon` (`.png` / `.svg`, non-empty, `<= 200_000` chars data URL), `artifact_facts`, `now_rfc3339_utc`, `resolve_executable_in_path` (Windows `.exe` -> `.cmd` -> `.bat` shim probing).
2. **`src/manifest.rs`**:
   - Strict whitelist validation for `fw-app.json` (`type`, `id`, `name`, `description`, `versionSource`, `package`, `service`, `commands`, `reservedNameExemptions`), matching `fast-window/.fast-window-dev-protocol/modules/fast-window-dev-app-manifest.mjs`.
3. **`src/deps.rs`**:
   - Checks `@tauri-apps/*` in `package.json` against `src-tauri/Cargo.lock` crate minor versions (`Ok`, `Loose`, `Drift`, `Unbound`).
4. **`src/catalog.rs`**:
   - Validates FastWindow v2 catalog shape (for offline `--verify --catalog <local.json>`) and builds the FastWindow catalog entry template JSON for `eucli-release publish --entry`:
     ```json
     {
       "type": "desktop-app",
       "id": "ai-draw",
       "name": "AI Draw",
       "description": "...",
       "version": "0.1.9",
       "icon": { "type": "data", "dataUrl": "data:image/svg+xml;base64,..." },
       "platforms": {
         "windows": {
           "downloadUrl": "{{downloadUrl}}",
           "sha256": "{{sha256}}",
           "sizeBytes": "{{sizeBytes}}"
         }
       },
       "commands": []
     }
     ```
5. **`src/packager.rs` & `src/verify.rs`**:
   - `pack_store_package` (`Archive` ZIP or `Exploded` overlay copy), `verify_store_package` (all 5 checks: `packaged-manifest`, `icon`, `windows-executable`, `no-reserved-data-dir`, optional local `catalog-entry`), `latest_artifact_in_dist`.
6. **`src/runner.rs`**:
   - Subprocess clients (`EucliRunClient`, `EucliReleaseClient`) wrapping `eucli-run` and `eucli-release` with PATH `.cmd` shim resolution and clean error propagation.

---

## 4. CLI Interface (`fw-release-protocol`)

Global options:
- `--config <PATH>`
- `--target <NAME>`
- `--eucli-release-config <PATH>`
- `--eucli-run-registry <PATH>`

Subcommands:
1. `fw-release-protocol config show`
2. `fw-release-protocol config set [--default-target <T>] [--eucli-release-bin <P>] [--eucli-run-bin <P>]`
3. `fw-release-protocol pack (--app-dir <DIR> | --app <ID>) --input <RAW_ZIP> [--form archive|exploded] [--out-dir <DIR>] [--json]`
4. `fw-release-protocol verify (--app-dir <DIR> | --app <ID>) [--zip <ZIP>] [--catalog <LOCAL_CATALOG>] [--json]`
5. `fw-release-protocol publish (--app-dir <DIR> | --app <ID>) [--zip <ZIP>] [--force] [--dry-run] [--json]`
   - Always runs `verify_store_package` BEFORE invoking `eucli-release`.
6. `fw-release-protocol unpublish (--id <ID> | --app-dir <DIR> | --app <ID>) [--dry-run] [--json]`
7. `fw-release-protocol check-deps [--app-dir <DIR> | --registry <PATH>] [--json]`
   - If neither `--app-dir` nor `--registry` is specified, queries `eucli-run list --json` to scan all registered apps.

---

## 5. Rust Module Layout

```text
src/
├── lib.rs
├── main.rs
├── error.rs
├── common.rs
├── manifest.rs
├── deps.rs
├── catalog.rs
├── packager.rs
├── verify.rs
├── config.rs
├── runner.rs
└── cli.rs
```
