# T06: 移除源码目录 `dist` 写入旁路，使 `fw-release-protocol` 对应用源码目录纯只读

## 背景与目标
当前 `fw-release-protocol` 在执行 `pack`（未传 `--out-dir`）与 `publish --build` 时，默认把封装后的商店包写入 `<protocol_dir>/dist`（位于目标应用源码树内部），违背了「所有源码树零污染、外部工具对应用源码目录纯只读」的架构约束。

本任务目标：
1. **彻底移除 `<protocol_dir>/dist` 默认落点**：任何子命令（`pack`、`verify`、`publish`、`unpublish`、`check-deps`）在任何情况下都**不得向 `app_dir` 或 `protocol_dir` 写入任何文件或目录**。
2. **确立便携外部默认产出目录**：未显式传 `--out-dir` 时，商店包统一写入便携配置的 `store_out_dir/<app_id>`；若未配置 `store_out_dir`，默认写入 `<config.toml 所在目录>/dist/<app_id>`。
3. **补齐配置与 CLI 开关**：在 `config.toml` 与 `config set/show` 中支持 `store_out_dir`，在 `publish` 中支持 `--out-dir`（与 `--zip` 互斥，配合 `--build` 使用）。

## 修改范围（Scope）
仅限以下文件（禁止改动范围外的文件，禁止修改 `E:\dev\tools\` 部署文件）：
1. `src/config.rs`
2. `src/packager.rs`
3. `src/verify.rs`
4. `src/cli.rs`
5. `tests/cli_integration.rs`
6. `README.md`

## 详细规格

### 1. `src/config.rs`
- 在 `FwConfig` 结构体中新增字段：
  ```rust
  /// Optional external store package output root directory.
  /// Relative paths resolve against the directory containing `config.toml`.
  #[serde(default)]
  pub store_out_dir: Option<String>,
  ```
- `FwConfig::default()` 中 `store_out_dir: None`。
- 新增公开函数：
  ```rust
  /// Resolve the default external store package directory for an application:
  /// - If `config.store_out_dir` is configured (non-empty): `<store_out_dir>/<app_id>`
  ///   (relative paths resolve against the parent directory of `config_path`).
  /// - Otherwise: `<config_dir>/dist/<app_id>`.
  pub fn resolve_store_out_dir(
      config_path: &Path,
      config: &FwConfig,
      app_id: &str,
  ) -> Result<PathBuf>
  ```
  实现细节：
  - 取 `config_dir = config_path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."))`。
  - 若 `config.store_out_dir` 为 `Some(raw)` 且 `raw.trim()` 非空：
    - `base = Path::new(raw.trim())`
    - `root = if base.is_absolute() { base.to_path_buf() } else { config_dir.join(base) }`
  - 否则：`root = config_dir.join("dist")`
  - 最终路径 `candidate = root.join(app_id)`，使用 `std::path::absolute(&candidate)` 返回绝对规范路径，失败返回 `FwReleaseError::io`。
- 补充单元测试：
  - 默认无 `store_out_dir` 时解析为 `<config_dir>/dist/<app_id>`；
  - 相对 `store_out_dir`（如 `"store-packages"`）按 `<config_dir>` 解析为 `<config_dir>/store-packages/<app_id>`；
  - 绝对 `store_out_dir` 直接拼接 `<app_id>`；
  - `save_and_load_round_trip` 覆盖 `store_out_dir`。

### 2. `src/packager.rs`
- 修改 `pack_store_package` 签名，将 `out_dir` 改为必填 `&Path`（从类型系统层面杜绝回退到 `<protocol_dir>/dist`）：
  ```rust
  pub fn pack_store_package(
      app_dir: &Path,
      raw_zip: &Path,
      form: PackageForm,
      out_dir: &Path,
  ) -> Result<PackResult>
  ```
- 重写 `resolve_output_dir(out_dir: &Path) -> Result<PathBuf>`：
  - 若 `out_dir` 为绝对路径直接使用；
  - 若为相对路径，按当前工作目录 `std::env::current_dir()` 解析（**绝不再按 `protocol_dir` 解析**）；
  - 使用 `std::path::absolute` 返回规范绝对路径。
- 彻底删除 `protocol_dir.join("dist")` 相关逻辑与注释。
- 更新 `src/packager.rs` 内所有单元测试调用，传入外部临时目录 `out_dir`（绝不传入 `app_dir` 内部），并新增断言确认 `pack_store_package` 不会在 `app_dir` / `protocol_dir` 内创建任何新文件或目录。

### 3. `src/verify.rs`
- 将 `pub fn latest_artifact_in_dist(protocol_dir: &Path) -> Result<PathBuf>` 替换为：
  ```rust
  /// Locate the most recently modified artifact directly inside `out_dir`.
  pub fn latest_artifact_in_dir(out_dir: &Path) -> Result<PathBuf>
  ```
  - 直接读取 `out_dir`（不再自动拼接 `"dist"`）。
  - 忽略以 `.` 开头的隐藏文件/目录，仅看普通文件，按修改时间倒序、文件名升序排序取首个。
  - 若目录不可读或无文件，报错信息改为「商店包产出目录不可读 / 没有成品文件：{path}（可用 --zip 指定成品）」。
- 修改 `verify_store_package` 签名，使其不再隐式读 `<protocol_dir>/dist`：
  ```rust
  pub fn verify_store_package(
      app_dir: &Path,
      zip_path: &Path,
      catalog_path: Option<&Path>,
  ) -> Result<VerifyResult>
  ```
  - 校验 `zip_path` 非空，其余 5 项校验逻辑保持完全一致。
- 更新 `src/verify.rs` 内全部单元测试以适配新签名。

### 4. `src/cli.rs`
- `ConfigSetArgs` 新增选项：
  ```rust
  /// 设置商店包外部输出根目录（传空字符串清除）
  #[arg(long = "store-out-dir", value_name = "DIR")]
  store_out_dir: Option<String>,
  ```
- `run_config`:
  - `Show` 文本输出中增加一行 `store_out_dir：{}`（未设置显示 `（未设置）`）；JSON 输出自动包含 `store_out_dir`。
  - `Set` 处理 `args.store_out_dir`（用 `optional_trimmed` 处理空串清除）。
- `PackArgs`:
  - `--out-dir` 帮助文本更新为：`产出目录（默认取配置的 store_out_dir/<app_id> 或 <配置目录>/dist/<app_id>；相对路径按当前目录解析）`。
- `VerifyArgs`:
  - `--zip` 帮助文本更新为：`待校验的商店包（默认取外部商店包产出目录最新成品）`。
- `PublishArgs`:
  - 新增选项：
    ```rust
    /// 配合 --build 指定商店包产出目录（默认取外部产出目录，与 --zip 互斥）
    #[arg(long = "out-dir", value_name = "DIR", conflicts_with = "zip")]
    out_dir: Option<PathBuf>,
    ```
- 在 `Session` 中新增辅助方法：
  ```rust
  fn default_store_out_dir(&self, app_id: &str) -> Result<PathBuf> {
      config::resolve_store_out_dir(&self.config_path, &self.config, app_id)
  }
  ```
- 更新 `run_pack`：
  - 先读取 `protocol_dir` 和 `facts`（为了拿到 `facts.id`），若 `args.out_dir` 为 `Some(d)` 则用 `d`，否则用 `session.default_store_out_dir(&facts.id)?`。
  - 调用 `packager::pack_store_package(&app_dir, &args.input, args.form.into(), &out_dir)?`。
- 更新 `run_verify`：
  - 若 `args.zip` 为 `Some(p)` 则直接用 `p`；否则读取 `facts.id`，调用 `verify::latest_artifact_in_dir(&session.default_store_out_dir(&facts.id)?)?` 定位最新成品。
  - 调用 `verify::verify_store_package(&app_dir, &zip_path, args.catalog.as_deref())?`。
- 更新 `run_publish` 与 `resolve_publish_artifact`：
  - `args.build == true` 时：确定 `out_dir` 为 `args.out_dir`（若有）或 `session.default_store_out_dir(&facts.id)?`，调用 `packager::pack_store_package(app_dir, &raw_zip, PackageForm::Archive, &out_dir)?`。
  - `args.build == false` 时：若有 `args.zip` 用 `args.zip`；否则用 `verify::latest_artifact_in_dir(&session.default_store_out_dir(&facts.id)?)?`。
  - 校验时调用 `verify::verify_store_package(&app_dir, &zip_path, None)?`。

### 5. `tests/cli_integration.rs`
- 适配现有集成测试：所有原本断言 `<protocol_dir>/dist` 的测试改为断言外部产出目录 `<config_dir>/dist/<app_id>`（或显式 `--out-dir`）。
- 新增 3 个核心集成测试：
  1. `pack_verify_and_publish_build_never_write_into_app_dir`：在执行 `pack`、`verify`、`publish --build --dry-run` 前后递归快照 `app_dir` 的全部路径与文件修改状态，断言执行完毕后 `app_dir` 内**零新增、零修改**（不存在 `dist` 目录），且成品确实落在 `<config_dir>/dist/<app_id>/`。
  2. `config_store_out_dir_controls_default_pack_verify_and_publish`：通过 `config set --store-out-dir custom-out` 配置外部目录，依次测试 `config show`、`pack`（无 `--out-dir`）、`verify`（无 `--zip`）、`publish --dry-run`（无 `--zip`）、`publish --build --dry-run`（无 `--out-dir`），验证全部读写 `<config_dir>/custom-out/<app_id>/` 且不碰 `app_dir`。
  3. `publish_build_respects_explicit_out_dir`：测试 `publish --app <id> --build --out-dir <dir> --dry-run --json`，验证商店包落盘到 `<dir>` 且传给 `eucli-release` 的 `--asset` 即该路径；同时测试 `--out-dir` 与 `--zip` 互斥报错。

### 6. `README.md`
- 更新便携配置示例、`config set` 参数、`pack`/`verify`/`publish` 参数说明，明确写明：**`fw-release-protocol` 对应用源码目录纯只读，商店包默认输出到 `<配置目录>/dist/<app_id>`（或 `store_out_dir/<app_id>`），绝不写入应用源码树**。

## 验收标准
在仓库根目录全部通过（零警告、零失败）：
1. `cargo fmt --check`
2. `cargo clippy --all-targets -- -D warnings`
3. `cargo test`

## 提交规范
完成后在当前分支 `feat/external-store-out-dir` 执行一次干净提交（仅暂存 Scope 内改动的源码、测试与 README，不含 `docs/tasks/T06-external-store-out-dir.md` 或无关文件，或按 `git status` 仅提交已跟踪改动；文档本身也一并提交以便留档）。
提交信息：`feat(packager): move default store package output outside app source tree`
