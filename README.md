# `fw-release-protocol`

FastWindow 应用商店专用发布协议工具。它持有 **全部** FastWindow 商店领域规则——`fw-app.json` 严格清单、商店包打包（ZIP / 散装目录）、商店包离线校验、Tauri 前端包与 Rust crate 依赖一致性、FastWindow v2 商店目录条目格式——并把握发事务委托给通用的 `eucli-release`，把应用目录寻址委托给 `eucli-run`。

本工具**不包含任何 GitHub API 调用、令牌或 `gh` 逻辑**。

## 角色分工

| 工具 | 职责 |
| --- | --- |
| `eucli-run` | 与业务无关的应用注册表与动作调度：登记应用目录、解析应用路径、`list --json` 列出登记。 |
| `eucli-release` | 与业务无关的发布事务引擎：上传 GitHub Release 资产、按模板渲染条目并写回目录索引仓库、下架删除。 |
| `fw-release-protocol` | FastWindow 领域层：打包、离线校验、依赖体检、构造商店目录条目，然后调用上面两个工具完成实际事务。 |

应用侧只负责构建、装配、打原始 ZIP；**不持有发布逻辑与凭据**。

## 纯便携配置（`config.toml`）

配置永远跟随可执行文件，不存在全局配置目录（无 `%APPDATA%`、无 `~/.config`、无 `dirs` crate）。

解析优先级：

1. 显式 `--config <PATH>`
2. `<可执行文件所在目录>/config.toml`

```toml
default_target = "fast-window"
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
| `--target <NAME>` | 覆盖配置里的 `default_target` |
| `--eucli-release-config <PATH>` | 透传给 `eucli-release --config` |
| `--eucli-run-registry <PATH>` | 透传给 `eucli-run --registry` |

### `config show [--json]` / `config set`

```text
fw-release-protocol config show [--json]
fw-release-protocol config set [--default-target <T>] \
    [--eucli-release-bin <P>] [--eucli-run-bin <P>] \
    [--store-out-dir <DIR>]
```

`config set` 把改动写回配置文件（父目录自动创建）；可选 bin 与 `--store-out-dir` 传入空字符串即清除覆盖。`config show` 打印生效值（`--json` 时附带 `configPath`，JSON 中同样包含 `store_out_dir`）。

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
    [--build [--build-action <ACTION>] [--out-dir <DIR>]] \
    [--force] [--dry-run] [--json]
```

| 选项 | 含义 |
| --- | --- |
| `--zip <ZIP>` | 显式指定待发布商店包；省略时取外部商店包产出目录最新成品。与 `--build`、`--out-dir` 互斥。 |
| `--build` | 发布前先调用 `eucli-run run <ID> <ACTION> --json` 执行应用打包动作，拿到原始 ZIP 后自动 `pack` 成商店包再走后续流程。 |
| `--build-action <ACTION>` | 配合 `--build` 使用的 `eucli-run` 动作名，默认 `package`。 |
| `--out-dir <DIR>` | 配合 `--build` 指定商店包产出目录；省略时落到外部默认产出目录。与 `--zip` 互斥。 |
| `--force` / `--dry-run` | 覆盖已存在发布 / 只预演不写远程。 |

发布流程**先本地、后远程**：

1. 解析应用目录（`--app` 走 `eucli-run path`）。
2. 读协议目录清单、版本（`versionSource`）与图标。
3. 定位成品：`--zip` 直接使用；`--build` 则先执行打包动作（商店包写入 `--out-dir` 或外部默认产出目录）；否则取外部产出目录最新。
4. **先执行离线 `verify_store_package`**；失败即中止，绝不调用 `eucli-release`。
5. 构造 FastWindow v2 目录条目（保留 `{{downloadUrl}}` / `{{sha256}}` / `{{sizeBytes}}` 占位符）写入临时文件。
6. 调用 `eucli-release publish --target <T> --id <ID> --version <V> --asset <ZIP> --entry <JSON> [--force] [--dry-run] --json`。
7. 输出远程返回的 JSON（`--json`）或人类可读摘要。

`--build` 一条龙（构建日志实时透传到 stderr）：

```text
fw-release-protocol publish --app ai-draw --build --dry-run   # 先预演
fw-release-protocol publish --app ai-draw --build             # 构建 → 封装 → 校验 → 发布
```

使用 `--build` 时，`eucli-run` 的仓库 id 取 `--app`；若用 `--app-dir` 寻址，则回退为清单里的 `id`。打包动作写出的原始 ZIP 路径从回执 `data.artifact.path` 读取（相对路径按应用目录解析），随后交给 `pack` 封装为商店包，写入 `--out-dir` 指定的目录或外部默认产出目录（`<store_out_dir>/<app_id>` / `<配置目录>/dist/<app_id>`）。整条链路对应用源码目录纯只读。

### `unpublish`

```text
fw-release-protocol unpublish (--id <ID> | --app-dir <DIR> | --app <ID>) \
    [--dry-run] [--json]
```

`--id` 直接使用（校验 `^[A-Za-z0-9_-]+$`）；`--app-dir` / `--app` 则读取清单取得 `manifest.id`。随后调用 `eucli-release unpublish --target <T> --id <ID> [--dry-run] --json`。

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

# 6b. 或者一条龙：--build 让 eucli-run 先执行打包动作，再封装、校验、发布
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
├── common.rs     id / 严格 semver / 相对路径 / 图标 / 摘要 / 时间 / PATH 探测
├── manifest.rs   fw-app.json 严格白名单校验
├── deps.rs       Tauri 前端包 ↔ Rust crate 次版本一致性
├── catalog.rs    FastWindow v2 商店目录形状与条目模板
├── packager.rs   安全解包、确定性 ZIP、散装覆盖、商店包流水线
├── verify.rs     商店包离线校验与产出区成品定位
├── config.rs     纯便携 config.toml
└── runner.rs     eucli-run / eucli-release 子进程客户端
```
