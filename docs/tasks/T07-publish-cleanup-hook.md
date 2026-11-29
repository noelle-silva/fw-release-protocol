# T07: 为 `fw-release-protocol publish --build` 增加发布后自动调用 `package-cleanup` 收尾钩子

## 背景与目标
当应用仓库通过 `eucli-cf` 临时分支执行 `eucli-run run <id> package` 时，编译出的原始 ZIP 保留在该临时分支自己的 `runtime/` 目录内，供 `fw-release-protocol` 读取、封装商店包并发布；待发布流程结束后（无论成功或失败），需要通知 `eucli-run` 执行该应用的收尾清理动作（默认 `package-cleanup`），由应用侧退役销毁该临时分支及运行区，做到**零 C 盘写入、零主仓写入、零残留且 `fw-release-protocol` 依然与 `eucli-cf` 零耦合**。

本任务目标：
1. 在 `publish` 命令增加可选参数 `--cleanup-action <ACTION>`（默认 `"package-cleanup"`，与 `--zip` 互斥；传空字符串禁用收尾调用）。
2. 当 `publish --build` 执行完 `build-action` 拿到回执后，无论后续的解包、封装、离线校验或 `eucli-release publish` **成功还是失败**，退出前必须检查目标应用在 `eucli-run actions <id> --json` 中是否声明了该 `cleanup_action`：
   - 若**未声明**：静默跳过（100% 兼容不带收尾动作的普通仓库）；
   - 若**已声明**：调用 `eucli-run run <id> <cleanup_action> --json`（若打包回执的 `data.artifact.branch` 为非空字符串，则通过 `-- <branch>` 透传该分支名作为额外参数）。
3. 收尾失败处理规则：
   - 主发布流程成功、但收尾失败 → 返回收尾错误（非零退出码，绝不静默吞掉泄漏的临时分支）；
   - 主发布流程已失败、且收尾也失败 → 将收尾错误打印到 `stderr`，主返回值仍保留原始主错误。

## 修改范围（Scope）
仅限以下文件（禁止改动范围外的文件，禁止修改 `E:\dev\tools\` 部署文件）：
1. `src/runner.rs`
2. `src/cli.rs`
3. `tests/cli_integration.rs`
4. `README.md`

## 详细规格

### 1. `src/runner.rs`
- 在 `EucliRunClient` trait 中新增两个方法（保留原有 `run_action_json` 签名不变以兼容既有调用，或由 `run_action_json` 委托调用新方法）：
  ```rust
  /// Invoke `<eucli-run> [--registry <PATH>] actions <app_id> --json` and return the parsed JSON array.
  fn list_actions_json(
      &self,
      app_id: &str,
      registry_override: Option<&Path>,
  ) -> Result<Value>;

  /// Invoke `<eucli-run> [--registry <PATH>] run <app_id> <action> --json [-- <extra_args...>]`
  /// and return the parsed receipt JSON.
  fn run_action_json_with_args(
      &self,
      app_id: &str,
      action: &str,
      extra_args: &[String],
      registry_override: Option<&Path>,
  ) -> Result<Value>;
  ```
- 在 `CliEucliRunClient` 中实现：
  - `list_actions_json`：构造 `[--registry <PATH>] actions <app_id> --json`，用 `run_tool` 执行，退出码非 0 报 `failed_output`，解析 stdout JSON 并校验 `value.is_array()`（非数组返回 `FwReleaseError::Runner`）。
  - `run_action_json_with_args`：构造 `[--registry <PATH>] run <app_id> <action> --json`，若 `!extra_args.is_empty()` 则追加 `"--"` 与每个 `extra_args`；其余行为（`run_tool_streaming_stderr`、校验退出码与 `receipt["status"] == "succeeded"`）与原 `run_action_json` 完全一致。
  - 原 `run_action_json` 直接委托 `self.run_action_json_with_args(app_id, action, &[], registry_override)`。
- 新增两个纯函数：
  1. `pub fn has_action(actions_json: &Value, action_name: &str) -> bool`：检查 `actions_json`（JSON 数组 `[{"name": "...", "command": "..."}]`）中是否存在 `item.get("name").and_then(Value::as_str) == Some(action_name)`。
  2. `pub fn extract_optional_artifact_field(receipt: &Value, field: &str) -> Option<String>`：读取 `receipt.get("data").and_then(|d| d.get("artifact")).and_then(|a| a.get(field)).and_then(Value::as_str)`，去除首尾空白，非空时返回 `Some(trimmed.to_string())`，否则返回 `None`。
- 补充单元测试：
  - `list_actions_json` 正常返回数组、非数组/失败退出码报错；
  - `run_action_json_with_args` 验证追加 `-- <extra_args...>` 参数的精确传递；
  - `has_action` 与 `extract_optional_artifact_field` 覆盖命中、缺失、空串等边界情况。

### 2. `src/cli.rs`
- 在 `PublishArgs` 中新增选项：
  ```rust
  /// 配合 --build 在发布结束后调用的 eucli-run 收尾动作名（默认 package-cleanup；应用未声明则跳过，传空串禁用）
  #[arg(
      long = "cleanup-action",
      default_value = "package-cleanup",
      value_name = "ACTION",
      conflicts_with = "zip"
  )]
  cleanup_action: String,
  ```
- 重构 `run_publish`（保证无论成功还是失败，只要 `args.build == true` 且打包动作已返回成功，就一定会执行收尾）：
  1. 当 `args.build == true` 时：
     - 先确定 `repo_id = args.source.app.as_deref().unwrap_or(&facts.id)`，执行 `build_action` 拿到 `receipt`（若 `build_action` 本身失败，由应用侧 `package` 自行回滚，此处直接返回错误）。
     - 从 `receipt` 提取 `cleanup_branch = runner::extract_optional_artifact_field(&receipt, "branch")`。
     - 将剩余全部流程（`extract_artifact_path` → `pack_store_package` → `verify_store_package` → `build_fw_catalog_entry` → `eucli-release publish` → 格式化输出）放入一个独立辅助函数或闭包 `let main_result = (|| -> Result<i32> { ... })()`。
     - **无论 `main_result` 是 `Ok` 还是 `Err`**，执行收尾函数 `run_publish_cleanup(session, repo_id, args.cleanup_action.trim(), cleanup_branch.as_deref())`：
       - 若 `cleanup_action.is_empty()`：直接返回 `Ok(())`。
       - 调用 `session.run_client().list_actions_json(repo_id, session.eucli_run_registry.as_deref())?` 检查 `runner::has_action(&actions, cleanup_action)`：
         - 若为 `false`：直接返回 `Ok(())`（静默跳过）。
         - 若为 `true`：构造 `extra_args = cleanup_branch.map(|b| vec![b.to_string()]).unwrap_or_default()`，调用 `session.run_client().run_action_json_with_args(repo_id, cleanup_action, &extra_args, session.eucli_run_registry.as_deref())?`，返回 `Ok(())`。
     - 合并结果：
       - `(Ok(code), Ok(()))` → `Ok(code)`
       - `(Ok(_), Err(cleanup_err))` → `Err(cleanup_err)`
       - `(Err(main_err), Ok(()))` → `Err(main_err)`
       - `(Err(main_err), Err(cleanup_err))` → `eprintln!("警告：发布失败后的收尾动作执行失败：{cleanup_err}"); Err(main_err)`
  2. 当 `args.build == false` 时，行为与现有完全一致，不调用任何收尾动作。

### 3. `tests/cli_integration.rs`
- 适配现有 `publish --build` 测试中的 mock `eucli-run` 脚本，使其也响应 `actions <id> --json`（如返回 `[{"name":"package","command":"..."}]`）。
- 新增 4 个端到端集成测试：
  1. `publish_build_runs_cleanup_action_after_success_with_branch_arg`：mock `eucli-run` 声明了 `package` 和 `package-cleanup`，`package` 回执中 `data.artifact.branch = "000-ephemeral/pkg-123"`，验证 `eucli-release publish` 之后 `eucli-run` 收到精确参数 `run <id> package-cleanup --json -- 000-ephemeral/pkg-123`，且顺序严格在 `eucli-release publish` 之后。
  2. `publish_build_runs_cleanup_action_even_when_release_fails`：mock `eucli-release` 返回失败退出码，验证即便发布失败，`package-cleanup` 仍被调用并传入分支名，且命令最终仍返回发布失败错误。
  3. `publish_build_skips_cleanup_when_repo_does_not_declare_it`：mock `eucli-run actions` 只声明 `package`、无 `package-cleanup`，验证发布正常成功且未调用 `run <id> package-cleanup`。
  4. `publish_build_fails_when_cleanup_fails_after_publish_success`：mock `eucli-release` 成功但 `package-cleanup` 返回失败，验证最终命令退出非零并报告收尾失败。

### 4. `README.md`
- 补充 `--cleanup-action` 参数说明以及 `publish --build` 的完整生命周期（构建 → 封装 → 校验 → 上传 → 自动收尾清理）。

## 验收标准
在当前工作目录全部通过（零警告、零失败）：
1. `cargo fmt --check`
2. `cargo clippy --all-targets -- -D warnings`
3. `cargo test`

## 提交规范
完成后在当前分支 `feat/publish-cleanup-hook` 执行一次干净提交（包含 Scope 内修改与 `docs/tasks/T07-publish-cleanup-hook.md`）。
提交信息：`feat(publish): run optional eucli-run cleanup action after publish --build`。
严禁执行 `git push`，严禁手工合并 `main`。
