# `fw-release-protocol`

FastWindow 应用商店专用发布协议工具。它持有 **全部** FastWindow 商店领域规则——`fw-app.json` 严格清单、商店包打包（ZIP / 散装目录）、商店包离线校验、Tauri 前端包与 Rust crate 依赖一致性、FastWindow v2 商店目录条目格式——并把握发事务委托给通用的 `eucli-release`，把应用目录寻址委托给 `eucli-run`。

本工具**不包含任何 GitHub API 调用、令牌或 `gh` 逻辑**。

## 角色分工

| 工具 | 职责 |
| --- | --- |
| `eucli-run` | 与业务无关的应用注册表与动作调度：登记应用目录、解析应用路径、`list --json` 列出登记。 |
| `eucli-release` | 与业务无关、完全无状态的发布事务引擎：把成品上传到应用自己的源仓库 GitHub Release，按命令行声明的协议参数更新渠道索引仓库或下架条目。 |
| `fw-release-protocol` | FastWindow 领域层：打包、离线校验、依赖体检、解析应用源仓库、构造商店目录条目，然后把完整协议参数传给无状态 `eucli-release` 完成发布事务。 |

应用侧只负责构建、装配、打原始 ZIP；**不持有发布逻辑与凭据**。

## 纯便携配置（`config.toml`）

配置永远跟随可执行文件，不存在全局配置目录（无 `%APPDATA%`、无 `~/.config`、无 `dirs` crate）。

解析优先级：

1. 显式 `--config <PATH>`
2. `<可执行文件所在目录>/config.toml`

```toml
# 渠道索引默认值（FastWindow 官方商店目录）
index_repo = "noelle-silva/fast-window-plugins-download"
index_branch = "main"
index_file = "catalog.json"
# 可选；省略时按 PATH 解析（Windows 上依次探测 .exe / .cmd / .bat 垫片）
eucli_release_bin = "eucli-release"
eucli_run_bin = "eucli-run"
# 可选；商店包外部输出根目录。相对路径按 config.toml 所在目录解析，
# 省略时使用 <配置目录>/dist。最终落点为 <store_out_dir>/<app_id>。
store_out_dir = "store-packages"
```

把二进制复制到另一个目录，就得到一个拥有独立 `config.toml` 的实例。

> **源码树纯只读**：`fw-release-protocol` 的所有子命令（`pack`、`verify`、`publish`、`unpublish`、`check-deps`）都不会向应用目录（`app_dir`）或其协议目录（`protocol_dir`）写入任何文件或目录。商店包默认输出到 **`<配置目录>/dist/<app_id>`**（配置了 `store_out_dir` 时为 **`<store_out_dir>/<app_id>`**），绝不写入应用源码树。

## 命令一览

全局选项（对全部子命令生效）：

| 选项 | 含义 |
| --- | --- |
| `--config <PATH>` | 显式配置路径 |
| `--index-repo <OWNER/REPO>` | 覆盖配置里的 `index_repo`（在 `config set` 中用于写入配置） |
| `--index-branch <BRANCH>` | 覆盖配置里的 `index_branch`（在 `config set` 中用于写入配置） |
| `--index-file <PATH>` | 覆盖配置里的 `index_file`（在 `config set` 中用于写入配置） |
| `--eucli-run-registry <PATH>` | 透传给 `eucli-run --registry` |

### `config show [--json]` / `config set`

```text
fw-release-protocol config show [--json]
fw-release-protocol config set [--index-repo <OWNER/REPO>] \
    [--index-branch <BRANCH>] [--index-file <PATH>] \
    [--eucli-release-bin <P>] [--eucli-run-bin <P>] \
    [--store-out-dir <DIR>]
```

`config set` 把改动写回配置文件（父目录自动创建，校验 `index_repo` 为合法 `owner/repo`、`index_branch` 非空、`index_file` 为安全相对路径）；可选 bin 与 `--store-out-dir` 传入空字符串即清除覆盖。`config show` 打印生效值（`--json` 时附带 `configPath`）。

### `pack`

```text
fw-release-protocol pack (--app-dir <DIR> | --app <ID>) --input <RAW_ZIP> \
    [--form archive|exploded] [--out-dir <DIR>] [--json]
```

把应用产出的原始 ZIP 转成商店包：解包、写入 `assets/<图标>`、生成带具体 `version` 的商店 `fw-app.json`，然后按 `--form` 产出确定性 ZIP（默认）或散装目录。

产出目录默认是 **`<store_out_dir>/<app_id>`**（未配置 `store_out_dir` 时为 `<配置目录>/dist/<app_id>`）；`--out-dir` 绝对路径原样使用，相对路径按**当前工作目录**解析。整个过程对应用源码目录纯只读。

### `verify`

```text
fw-release-protocol verify (--app-dir <DIR> | --app <ID>) \
    [--zip <ZIP>] [--catalog <LOCAL_CATALOG>] [--json]
```

离线校验商店包，按顺序执行 5 项检查，首个失败即中止：

1. `packaged-manifest`：包内清单与源清单逐字段一致（`type` / `id` / `name` / `description` / `commands` / `service` / `windowsExecutable` / `icon` / 版本）。
2. `icon`：包内图标存在且非空。
3. `windows-executable`：包内入口 `.exe` 存在。
4. `no-reserved-data-dir`：包内不得出现保留目录 `data`（除非清单 `reservedNameExemptions` 显式豁免）。
5. `catalog-entry`（仅当提供 `--catalog`）：本地商店目录里的同 id 条目版本与 sha256 与成品一致。

未指定 `--zip` 时取外部商店包产出目录（`<store_out_dir>/<app_id>` 或 `<配置目录>/dist/<app_id>`）中最新修改的成品；该校验对应用源码目录纯只读。

### `publish`

```text
fw-release-protocol publish (--app-dir <DIR> | --app <ID>) [--zip <ZIP>] \
    [--release-repo <OWNER/REPO>] \
    [--build [--build-action <ACTION>] [--cleanup-action <ACTION>] [--out-dir <DIR>]] \
    [--force] [--dry-run] [--json]
```

| 选项 | 含义 |
| --- | --- |
| `--zip <ZIP>` | 显式指定待发布商店包；省略时取外部商店包产出目录最新成品。与 `--build`、`--out-dir`、`--cleanup-action` 互斥。 |
| `--release-repo <OWNER/REPO>` | 显式指定承载 GitHub Release 资产的源仓库；省略时自动通过 `git -C <app_dir> remote get-url origin` 解析 GitHub 仓库（支持 `owner/repo`、`https://github.com/owner/repo(.git)`、`git@github.com:owner/repo(.git)`、`ssh://git@github.com/owner/repo(.git)`，非 GitHub 远程直接快速失败）。 |
| `--build` | 发布前先调用 `eucli-run run <ID> <ACTION> --json` 在已登记的主仓库目录执行打包动作，拿到原始 ZIP 后自动 `pack` 成商店包再走后续流程。**仅允许配合 `--app <ID>` 使用，禁止与 `--app-dir` 混用**（避免读分支清单却编主分支代码）。 |
| `--build-action <ACTION>` | 配合 `--build` 使用的 `eucli-run` 动作名，默认 `package`。 |
| `--cleanup-action <ACTION>` | 配合 `--build` 在发布流程结束后调用的 `eucli-run` 收尾钩子，默认 `package-cleanup`；本工具自身不会开 CF 分支，应用未声明该动作则静默跳过，传空字符串禁用。 |
| `--out-dir <DIR>` | 配合 `--build` 指定商店包产出目录；省略时落到外部默认产出目录。与 `--zip` 互斥。 |
| `--force` / `--dry-run` | 覆盖已存在发布 / 只预演不写远程。 |

发布流程**先本地、后远程**（去中心化源仓库发布 + 渠道索引更新）：

1. 解析应用目录（`--app` 走 `eucli-run path`）。
2. 读协议目录清单、版本（`versionSource`）与图标。
3. 定位成品：`--zip` 直接使用；`--build` 则先执行打包动作（商店包写入 `--out-dir` 或外部默认产出目录）；否则取外部产出目录最新。
4. **先执行离线 `verify_store_package`**；失败即中止，绝不调用 `eucli-release`。
5. 解析目标 GitHub Release 源仓库（`--release-repo` 或 `git remote get-url origin`）。
6. 构造 FastWindow v2 目录条目（保留 `{{downloadUrl}}` / `{{sha256}}` / `{{sizeBytes}}` 占位符）写入临时文件。
7. 调用无状态 `eucli-release publish --release-repo <OWNER/REPO> --tag-template v{id}-{version} --id <ID> --version <V> --asset <ZIP> --entry <JSON> --index-repo <INDEX_REPO> --index-branch <INDEX_BRANCH> --index-mode aggregate-array --index-file <INDEX_FILE> --array-field apps --id-field id --version-field version --sort-by name --timestamp-field generatedAt --require-existing-index --history-field versions [--force] [--dry-run] --json`。
8. 输出远程返回的 JSON（`--json`）或人类可读摘要。

`--build` 一条龙（构建日志实时透传到 stderr）：

```text
fw-release-protocol publish --app ai-draw --build --dry-run   # 先预演
fw-release-protocol publish --app ai-draw --build             # 构建 → 封装 → 校验 → 上传 → 自动收尾清理
```

`--build` 必须配合 `--app <ID>` 使用（不能与 `--app-dir` 混用），`eucli-run` 的仓库 id 即取 `--app`。打包动作写出的原始 ZIP 路径从回执 `data.artifact.path` 读取（相对路径按应用目录解析），随后交给 `pack` 封装为商店包，写入 `--out-dir` 指定的目录或外部默认产出目录（`<store_out_dir>/<app_id>` / `<配置目录>/dist/<app_id>`）。整条链路对应用源码目录纯只读。

#### 主分支发布 vs CF 分支工作树发布

这两种发布路径的边界明确分开，不要混用：

- **主分支发布（`--app <ID> --build`）**：`eucli-run` 注册表里登记的通常是主分支仓库目录，执行 `fw-release-protocol publish --app <ID> --build` 会直接在该已登记目录里触发应用的 `package` 动作并完成封装、校验与发布。
- **CF 分支工作树发布（`--app-dir <分支工作树>`，不加 `--build`）**：如果你在 `eucli-cf` 开发空间里开了独立分支（例如 `...\worktrees\<任务>\<主题>`），想直接从该分支发布而不碰主分支，请按以下三步执行：

```text
# 1. 在 CF 分支工作树内自行构建并打出原始 ZIP
# 2. 用 --app-dir 指向分支工作树封装商店包（对分支源码只读）
fw-release-protocol pack --app-dir <分支工作树路径> --input <分支产出的原始ZIP>

# 3. 用 --app-dir 指向同一分支工作树完成校验与发布（不要加 --build）
fw-release-protocol publish --app-dir <分支工作树路径> --dry-run
fw-release-protocol publish --app-dir <分支工作树路径>
```

> 为什么禁止 `--app-dir <分支工作树> --build`？因为 `--build` 底层会调 `eucli-run run <ID> package`，执行目录来自 `eucli-run` 登记的主仓库，而不是 `--app-dir`；为防止“清单读的是分支、编出来的却是主分支代码”，代码层面已直接拦截该组合。

#### `--build` 完整生命周期与可选收尾钩子

```text
构建（eucli-run run <ID> <build-action>）
  → 封装（pack：原始 ZIP → 商店包）
  → 校验（离线 verify_store_package）
  → 上传（eucli-release publish）
  → 可选收尾清理（若应用声明了 cleanup-action）
```

> **现状说明**：`fw-release-protocol` 自身不会调用 `eucli-cf` 创建临时分支；当前大多数应用的 `package` 动作也仍是直接在已登记的主分支目录里编译。`--cleanup-action` 是预留给“在自己的 `package` 动作里临时开 CF 分支构建、发完后再销毁”这类仓库的收尾钩子；普通仓库未声明该动作时自动静默跳过。

只要打包动作成功返回，**无论后续封装、校验、上传成功还是失败**，退出前都会检查目标应用是否在 `eucli-run actions <ID> --json` 中声明了 `--cleanup-action`（默认 `package-cleanup`）：

- **未声明**：静默跳过，普通仓库无需任何改动即可继续使用。
- **已声明**：调用 `eucli-run run <ID> <cleanup-action> --json`；若打包回执的 `data.artifact.branch` 为非空字符串，则追加 `-- <branch>` 把临时分支名透传给收尾动作，由应用侧退役销毁临时分支与运行区。

收尾失败按以下规则合并结果：

| 主发布流程 | 收尾动作 | 最终结果 |
| --- | --- | --- |
| 成功 | 成功 | 成功 |
| 成功 | 失败 | 返回收尾错误（非零退出码），绝不静默吞掉泄漏的临时分支 |
| 失败 | 成功 | 保留原始主错误 |
| 失败 | 失败 | `stderr` 打印收尾错误，主返回值仍为原始主错误 |

收尾调用完全通过 `eucli-run` 的通用 `actions` / `run` 接口完成，`fw-release-protocol` 依然与 `eucli-cf` 零耦合；`--cleanup-action ""` 可显式禁用收尾调用。

### `unpublish`

```text
fw-release-protocol unpublish (--id <ID> | --app-dir <DIR> | --app <ID>) \
    [--dry-run] [--json]
```

`--id` 直接使用（校验 `^[A-Za-z0-9_-]+$`）；`--app-dir` / `--app` 则读取清单取得 `manifest.id`。随后调用无状态 `eucli-release unpublish --index-repo <INDEX_REPO> --index-branch <INDEX_BRANCH> --index-mode aggregate-array --index-file <INDEX_FILE> --array-field apps --id-field id --version-field version --timestamp-field generatedAt --id <ID> [--dry-run] --json`。

### `check-deps`

```text
fw-release-protocol check-deps [--app-dir <DIR> | --registry <PATH>] [--json]
```

检查应用的 `@tauri-apps/*` 前端包与 `src-tauri/Cargo.lock` 对应 crate 的**次版本**一致性（`tauri`、`tauri-plugin-*`；`@tauri-apps/cli` 按 `tauri` 核对）：

- `--app-dir`：只检查单个应用。
- `--registry`：读取 `eucli-run` v1 `registry.json`（`{ "version": 1, "repos": { id: { "path": … } } }`）**或**旧版 `app-registry.json`（`{ "apps": { id: path } }`），按应用名升序检查全部条目。
- 都不给：调用 `eucli-run list --json` 取全部登记应用逐个检查。

判定：已装次版本不符 → `failing`；声明区间仍是 `^` / 通配、可能漂到别的次版本 → `loose` 警告；不依赖 Tauri 前端包 → `skipped`；目录不可用 → `unavailable`。**只要有 `failing` 或 `unavailable`，退出码为 1**，否则 0。

## FastWindow 端到端发布工作流

```text
# 1. 应用自己构建并打原始 ZIP（应用侧）
#    产出 dist/ai-draw-0.1.9.zip

# 2. 登记应用目录（只需一次）
eucli-run register ai-draw E:\apps\ai-draw

# 3. 打包成商店包（写入外部产出目录，默认 <配置目录>/dist/ai-draw）
fw-release-protocol pack --app ai-draw --input dist\ai-draw-0.1.9.zip

# 4. 发布前体检
fw-release-protocol check-deps --app-dir E:\apps\ai-draw
fw-release-protocol verify --app ai-draw

# 5. 预演，确认参数无误
fw-release-protocol publish --app ai-draw --dry-run

# 6. 真正发布：本地校验通过后，交给 eucli-release 上传资产并写回目录
fw-release-protocol publish --app ai-draw

# 6b. 或者一条龙：--build 让 eucli-run 先执行打包动作，再封装、校验、上传，
#     最后由应用声明的 package-cleanup 动作自动收尾（未声明则跳过）
fw-release-protocol publish --app ai-draw --build

# 7. 需要下架时
fw-release-protocol unpublish --app ai-draw --dry-run
fw-release-protocol unpublish --app ai-draw
```

## 构建与验证

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

## 模块地图

```text
src/
├── main.rs       二进制入口
├── lib.rs        模块导出
├── cli.rs        参数解析、子命令编排与输出
├── error.rs      统一错误类型
├── common.rs     id / 严格 semver / 相对路径 / GitHub 源仓库解析 / 图标 / 摘要 / 时间 / PATH 探测
├── manifest.rs   fw-app.json 严格白名单校验
├── deps.rs       Tauri 前端包 ↔ Rust crate 次版本一致性
├── catalog.rs    FastWindow v2 商店目录形状与条目模板
├── packager.rs   安全解包、确定性 ZIP、散装覆盖、商店包流水线
├── verify.rs     商店包离线校验与产出区成品定位
├── config.rs     纯便携 config.toml
└── runner.rs     eucli-run / eucli-release 子进程客户端
```
