# T04 — Implement CLI, Integration Tests & README (`fw-release-protocol`)

## Objective
Implement `src/cli.rs`, finalize `src/main.rs`, add comprehensive end-to-end integration tests in `tests/cli_integration.rs`, and write `README.md` for `fw-release-protocol`.

Read `docs/ARCHITECTURE.md` and inspect all existing `src/*.rs` modules first.

## Scope
Edit/create ONLY:
- `src/cli.rs`
- `src/main.rs`
- `tests/cli_integration.rs`
- `README.md`

## Functional Requirements

### 1. `src/cli.rs`
Implement all global flags and subcommands from `docs/ARCHITECTURE.md` Section 4 using `clap` derive:
- Global: `--config <PATH>`, `--target <NAME>`, `--eucli-release-config <PATH>`, `--eucli-run-registry <PATH>`
- `config`:
  - `show [--json]`
  - `set [--default-target <T>] [--eucli-release-bin <P>] [--eucli-run-bin <P>]` (also allow clearing bin overrides with empty string or keep simple trim non-empty)
- `pack`:
  - `(--app-dir <DIR> | --app <ID>)` (mutually exclusive, one required)
  - `--input <RAW_ZIP>`
  - `--form archive|exploded` (default `archive`)
  - `--out-dir <DIR>`
  - `--json`
- `verify`:
  - `(--app-dir <DIR> | --app <ID>)` (mutually exclusive, one required)
  - `--zip <ZIP>`
  - `--catalog <LOCAL_CATALOG>`
  - `--json`
- `publish`:
  - `(--app-dir <DIR> | --app <ID>)` (mutually exclusive, one required)
  - `--zip <ZIP>` (if omitted, uses `verify::latest_artifact_in_dist(&protocol_dir)?`)
  - `--force`, `--dry-run`, `--json`
  - Flow:
    1. Resolve `app_dir` (`--app-dir` directly, or via `CliEucliRunClient::resolve_app_dir(app_id, registry_override)`).
    2. Locate `protocol_dir`, load `manifest = manifest::load_manifest_facts(&protocol_dir)?`.
    3. Read `version = common::read_version(&app_dir, &manifest.version_source)?`.
    4. Build `icon = common::build_catalog_icon(&app_dir, &manifest.icon)?`.
    5. Run offline `verify::verify_store_package(&app_dir, Some(&zip_path), None)?` BEFORE invoking `eucli-release`!
    6. Construct entry JSON via `catalog::build_fw_catalog_entry(&manifest, &version, &icon)` and write it to a `tempfile::NamedTempFile` (keep file alive across `eucli-release` call).
    7. Call `CliEucliReleaseClient::publish(...)`.
    8. Print JSON (`--json`) or clean human summary.
- `unpublish`:
  - `(--id <ID> | --app-dir <DIR> | --app <ID>)` (mutually exclusive, one required)
  - `--dry-run`, `--json`
  - If `--id` is given: use directly (validate `common::is_safe_id`).
  - If `--app-dir` or `--app` is given: resolve `app_dir`, load `fw-app.json` to get `manifest.id`.
  - Call `CliEucliReleaseClient::unpublish(...)`.
- `check-deps`:
  - `--app-dir <DIR>` and `--registry <PATH>` (mutually exclusive)
  - `--json`
  - If `--app-dir` given: inspect single app.
  - Else if `--registry` given: parse BOTH `eucli-run` v1 `registry.json` (`{ "version": 1, "repos": { id: { "path": ... } } }`) AND legacy `app-registry.json` (`{ "apps": { id: path } }`), inspect all entries in sorted order.
  - Else (neither flag given): call `CliEucliRunClient::list_apps_json(registry_override)` to get registered repos and inspect each!
  - Exit code `1` if any app has `AppDepStatus::Failing` or `AppDepStatus::Unavailable`, else `0`.

### 2. `tests/cli_integration.rs`
Invoke compiled binary `env!("CARGO_BIN_EXE_fw-release-protocol")`:
1. Pure portable config test: copy binary into a `TempDir`, run `config set` & `config show` WITHOUT `--config`, assert `<copied_exe_dir>/config.toml` is created right next to binary.
2. `pack` (archive & exploded) + `verify` (valid, tampered, `--catalog` match/mismatch).
3. `check-deps` (`--app-dir`, `--registry` in both v1 and legacy formats, and via mock `eucli-run` shim!).
4. `publish` & `unpublish` end-to-end via mock `.cmd`/shell shims configured in `config.toml` (`eucli_run_bin` & `eucli_release_bin`), verifying:
   - Offline verification runs BEFORE `eucli-release` is invoked (broken zip fails without calling mock `eucli-release`!).
   - Valid `publish --app ai-draw --dry-run` passes exact `--target`, `--id`, `--version`, `--asset`, `--entry` (containing valid `type`, `icon.dataUrl`, `{{downloadUrl}}`/`{{sha256}}`/`{{sizeBytes}}`), `--dry-run`, `--json` to `eucli-release`.
   - `unpublish --app ai-draw --dry-run` resolves `manifest.id` and calls `eucli-release unpublish`.

### 3. `README.md`
Concise documentation covering: role separation (`eucli-run` / `eucli-release` / `fw-release-protocol`), pure portable `config.toml`, all subcommands, and end-to-end FastWindow release workflow.

## Verification
```powershell
cargo fmt --check
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
```
All 4 commands MUST pass with zero warnings.

## Git Commit
Stage explicit paths (`src/cli.rs`, `src/main.rs`, `tests/cli_integration.rs`, `README.md`) and commit with message:
`feat(cli): wire fw-release-protocol CLI, integration tests, and README`
