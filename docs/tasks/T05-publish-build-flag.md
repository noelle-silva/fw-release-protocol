# T05: 为 `fw-release-protocol publish` 增加 `--build` 一条龙打包发布开关

## 目标
为 `fw-release-protocol publish` 增加可选的 `--build` 开关（以及可选的 `--build-action`，默认 `"package"`），使用户只需一条命令即可完成「调用 `eucli-run` 执行应用打包 → `pack` 封装商店包 → `verify` 离线校验 → `eucli-release` 发布」完整链路：
```
fw-release-protocol publish --app <ID> --build [--force] [--dry-run] [--json]
```

## 修改范围（Scope）
仅限以下文件：
1. `src/runner.rs`
2. `src/cli.rs`
3. `tests/cli_integration.rs`
4. `README.md`

## 详细规格

### 1. `src/runner.rs`
- 在 `EucliRunClient` trait 中新增方法：
  ```rust
  /// Invoke `<eucli-run> [--registry <PATH>] run <app_id> <action> --json` and return the parsed receipt JSON.
  fn run_action_json(
      &self,
      app_id: &str,
      action: &str,
      registry_override: Option<&Path>,
  ) -> Result<Value>;
  ```
- 在 `CliEucliRunClient` 中实现 `run_action_json`：
  - 解析可执行文件同 `resolve_app_dir`（优先 `self.bin_name`，回退 `DEFAULT_RUN_BIN`）。
  - 构造参数：`[--registry <PATH>] run <app_id> <action> --json`。
  - **stderr 实时透传**：为了在长耗时构建期间让用户实时看到构建日志，启动子进程时使用 `Stdio::null()` 作为 stdin、`Stdio::piped()` 作为 stdout、`Stdio::inherit()` 作为 stderr（`Command::new(&executable).args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::inherit()).output()`）。
  - 校验退出码：若 `!output.status.success()`，尝试从 stdout 解析回执中的 `error` 字段并附带在 `FwReleaseError::Runner` 错误信息里；若无法解析则走 `failed_output`。
  - 解析 stdout JSON，验证 `receipt["status"].as_str() == Some("succeeded")`，否则返回带回执 `error` 信息的 `FwReleaseError::Runner`。
  - 返回解析后的 `Value`。
- 新增纯函数（`pub fn extract_artifact_path(receipt: &Value, app_dir: &Path) -> Result<PathBuf>`）：
  - 读取 `receipt.get("data").and_then(|d| d.get("artifact")).and_then(|a| a.get("path")).and_then(Value::as_str)`；
  - 去除首尾空白，若缺失或为空，返回清晰中文报错的 `FwReleaseError::Runner`；
  - 若为相对路径，按 `app_dir.join(raw_path)` 解析；若为绝对路径则直接使用；
  - 若路径不是已存在的普通文件（`!resolved.is_file()`），返回清晰的 `FwReleaseError::Runner` 错误。
- 补充单元测试：
  - fake `eucli-run` 脚本返回成功回执与有效 `data.artifact.path`；
  - fake `eucli-run` 返回非零退出码或 `status != "succeeded"` 时报错包含回执错误摘要；
  - `extract_artifact_path` 覆盖绝对路径、相对路径、缺失字段、文件不存在 4 种情况。

### 2. `src/cli.rs`
- 在 `PublishArgs` 中新增两个选项：
  ```rust
  /// 发布前先调用 eucli-run 执行打包动作并封装商店包（与 --zip 互斥）
  #[arg(long, conflicts_with = "zip")]
  build: bool,
  /// 配合 --build 使用的 eucli-run 动作名（默认 package）
  #[arg(long = "build-action", default_value = "package", value_name = "ACTION")]
  build_action: String,
  ```
- 在 `run_publish` 中：
  - 当 `args.build` 为 `true` 时：
    1. 确定要调用 `eucli-run` 的仓库 id：`let repo_id = args.source.app.as_deref().unwrap_or(&facts.id);`
    2. 校验 `args.build_action.trim()` 非空，否则返回 `FwReleaseError::Validation`；
    3. 调用 `session.run_client().run_action_json(repo_id, args.build_action.trim(), session.eucli_run_registry.as_deref())?`；
    4. 调用 `runner::extract_artifact_path(&receipt, &app_dir)?` 拿到原始 ZIP 路径；
    5. 调用 `packager::pack_store_package(&app_dir, &raw_zip, PackageForm::Archive, None)?` 封装商店包，将 `packed.output_path` 作为后续 `zip_path`；
    6. 接着无缝走既有逻辑：`verify::verify_store_package` → `catalog::build_fw_catalog_entry` → `session.release_client().publish(&request)` → 输出结果。
  - 当 `args.build` 为 `false` 时，行为与现有完全一致。

### 3. `tests/cli_integration.rs`
- 新增端到端集成测试：
  1. `publish_with_build_runs_eucli_run_packs_verifies_and_publishes`：配置 fake `eucli-run`（同时响应 `path <id>` 和 `run <id> package --json`，现场写出一个合法原始 ZIP 并输出标准回执 JSON）和 fake `eucli-release`，运行 `fw-release-protocol publish --app <id> --build --dry-run --json`，验证商店包已生成、已校验并通过 `--asset` 传给 `eucli-release`；
  2. `publish_rejects_build_combined_with_zip`：验证同时传 `--build` 和 `--zip` 时 clap 直接拒绝（非零退出码）。

### 4. `README.md`
- 补充 `fw-release-protocol publish --app <id> --build` 一条龙用法示例与参数说明。

## 验收标准
在当前工作目录全部通过（零警告、零失败）：
1. `cargo fmt --check`
2. `cargo clippy --all-targets -- -D warnings`
3. `cargo test`

## 提交规范
完成后在当前分支执行一次干净提交，提交信息：`feat(publish): add --build flag to run package and store-pack before publish`。
