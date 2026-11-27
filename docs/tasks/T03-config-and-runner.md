# T03 — Implement Pure Portable Config & Subprocess Runners (`fw-release-protocol`)

## Objective
Implement `src/config.rs` (pure portable config next to executable) and `src/runner.rs` (`EucliRunClient` and `EucliReleaseClient` wrappers with Windows `.cmd`/`.bat` shim support) according to `docs/ARCHITECTURE.md` (Sections 2 & 3).

## Scope
**ONLY edit `src/config.rs` and `src/runner.rs`.** Do NOT modify any other file.

## Functional Requirements

### Part A: `src/config.rs`
1. **`resolve_config_path(explicit: Option<&Path>) -> Result<PathBuf>`**
   - If `Some(p)`: return `Ok(p.to_path_buf())`.
   - Else: `std::env::current_exe()?.parent().ok_or(FwReleaseError::ExeDirNotFound)?.join("config.toml")`.
   - **NO `%APPDATA%`, NO `dirs`, NO config-dir env vars.**
2. **`load_config(path: &Path) -> Result<FwConfig>`**
   - If `!path.exists()`: return `Ok(FwConfig::default())` (`default_target = "fast-window"`, `eucli_release_bin = None`, `eucli_run_bin = None`).
   - Parse TOML; validate `default_target` is trimmed non-empty.
3. **`save_config(path: &Path, config: &FwConfig) -> Result<()>`**
   - Validate non-empty `default_target`, auto-create parent dirs, write `toml::to_string_pretty`.

### Part B: `src/runner.rs`
1. **Shared helper `resolve_bin(configured: Option<&str>, fallback: &str) -> Result<PathBuf>`**:
   - Use `configured` if `Some` and non-empty after trim, else `fallback`.
   - Call `crate::common::resolve_executable_in_path(name)`. If `None`, return `Err(FwReleaseError::Runner(format!("executable not found in PATH: {name}")))`.
2. **`CliEucliRunClient` implementing `EucliRunClient`**:
   - Accepts `bin_name: String` (default `"eucli-run"`).
   - `resolve_app_dir(&self, app_id: &str, registry_override: Option<&Path>) -> Result<PathBuf>`:
     - Spawns resolved binary with `[ "--registry", <reg> ]` (if `Some`) + `["path", app_id]`.
     - Checks exit code 0, trims stdout, verifies path is non-empty and `PathBuf::from(trimmed).is_dir()`.
   - `list_apps_json(&self, registry_override: Option<&Path>) -> Result<serde_json::Value>`:
     - Spawns resolved binary with `[ "--registry", <reg> ]` (if `Some`) + `["list", "--json"]`.
     - Parses stdout as `serde_json::Value` (note: `eucli-run list --json` prints valid JSON even when some repos are broken with exit code 1; if stdout parses as a JSON array, return it even if exit code == 1! Only error if stdout is empty/unparseable or exit code != 0 && != 1).
3. **`CliEucliReleaseClient` implementing `EucliReleaseClient`**:
   - `publish(&self, req: &ReleasePublishRequest) -> Result<serde_json::Value>`:
     - Builds args:
       - If `req.release_config` is `Some(c)`: `--config <c>`
       - `--target <req.target>`
       - `publish` `--id <req.id>` `--version <req.version>` `--asset <req.asset>` `--entry <req.entry_json_path>`
       - `--force` (if `req.force`)
       - `--dry-run` (if `req.dry_run`)
       - `--json`
     - Spawns resolved `req.release_bin`, requires exit code 0, parses stdout JSON. On non-zero exit, surface stderr/stdout clearly as `FwReleaseError::Runner`.
   - `unpublish(&self, req: &ReleaseUnpublishRequest) -> Result<serde_json::Value>`:
     - Builds args: `[--config <c>] --target <t> unpublish --id <id> [--dry-run] --json`.
     - Spawns resolved `req.release_bin`, requires exit code 0, parses stdout JSON.

## Unit Tests Required
- In `src/config.rs`: missing config returns defaults, save/load round-trip, explicit vs portable exe-dir path resolution, empty `default_target` rejected.
- In `src/runner.rs`: mock `.cmd` (on Windows) / `.sh` (on Unix) shim scripts testing `resolve_app_dir`, `list_apps_json` (including exit code 1 with broken entry JSON array), `publish` argument verification (flag propagation `--config`, `--target`, `--entry`, `--force`, `--dry-run`, `--json`), `unpublish`, and missing binary error.

## Verification
```powershell
cargo fmt --check
cargo test config
cargo test runner
cargo clippy --all-targets -- -D warnings
```
All 4 commands MUST pass with zero warnings.

## Git Commit
Stage `src/config.rs` and `src/runner.rs`, commit with message:
`feat(config,runner): implement portable config and eucli-run/eucli-release clients`
