//! Command-line entry point: argument parsing, subcommand dispatch and output.
//!
//! The CLI owns presentation only. Every domain rule lives in the sibling
//! modules and every remote transaction is delegated to `eucli-release` (with
//! app directory lookup delegated to `eucli-run`).

use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::catalog;
use crate::common::{self, is_safe_id};
use crate::config::{self, FwConfig};
use crate::deps::{self, AppDepCandidate, AppDepReport, AppDepStatus, DepEntry, DepEntryStatus};
use crate::error::{FwReleaseError, Result};
use crate::manifest;
use crate::packager::{self, PackageForm};
use crate::runner::{
    self, CliEucliReleaseClient, CliEucliRunClient, EucliReleaseClient, EucliRunClient,
    ReleasePublishRequest, ReleaseUnpublishRequest,
};
use crate::verify;

/// Parse `args` and run the requested subcommand, returning the process exit code.
pub fn run_from_args<I, T>(args: I) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(error) => {
            let exit_code = error.exit_code();
            let _ = error.print();
            return exit_code;
        }
    };
    match dispatch(cli) {
        Ok(exit_code) => exit_code,
        Err(error) => {
            eprintln!("错误：{error}");
            1
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "fw-release-protocol",
    version,
    about = "FastWindow 应用商店发布协议工具：打包、离线校验、依赖一致性检查与发布事务编排"
)]
struct Cli {
    #[command(flatten)]
    global: GlobalArgs,
    #[command(subcommand)]
    command: Command,
}

/// Options shared by every subcommand.
#[derive(Debug, Args)]
struct GlobalArgs {
    /// 显式指定便携配置路径（默认取可执行文件同目录的 config.toml）
    #[arg(long, global = true, value_name = "PATH")]
    config: Option<PathBuf>,
    /// 覆盖（或在 config set 中设置）渠道索引仓库（owner/repo）
    #[arg(long = "index-repo", global = true, value_name = "OWNER/REPO")]
    index_repo: Option<String>,
    /// 覆盖（或在 config set 中设置）渠道索引分支
    #[arg(long = "index-branch", global = true, value_name = "BRANCH")]
    index_branch: Option<String>,
    /// 覆盖（或在 config set 中设置）渠道索引文件路径
    #[arg(long = "index-file", global = true, value_name = "PATH")]
    index_file: Option<String>,
    /// 透传给 eucli-run 的 --registry 路径
    #[arg(long = "eucli-run-registry", global = true, value_name = "PATH")]
    eucli_run_registry: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// 查看或修改便携配置
    #[command(subcommand)]
    Config(ConfigAction),
    /// 把应用产出的原始 ZIP 打包成 FastWindow 商店包
    Pack(PackArgs),
    /// 离线校验商店包
    Verify(VerifyArgs),
    /// 校验并发布商店包（先离线校验，再委托 eucli-release）
    #[command(after_help = "\
发布模式说明：
  1. 主分支一键发布（经 eucli-run 登记目录构建）：
     fw-release-protocol publish --app <ID> --build
  2. CF 分支工作树发布（不碰主分支，禁止加 --build）：
     先在分支工作树内自行编译出原始 ZIP，再依次执行：
       fw-release-protocol pack --app-dir <分支工作树> --input <原始ZIP>
       fw-release-protocol publish --app-dir <分支工作树>

注意：--build 只能配合 --app <ID> 使用，禁止与 --app-dir 混用，防止读分支清单却编主分支代码。")]
    Publish(PublishArgs),
    /// 从商店目录下架应用
    Unpublish(UnpublishArgs),
    /// 检查 @tauri-apps/* 前端包与 Rust crate 的次版本一致性
    CheckDeps(CheckDepsArgs),
}

#[derive(Debug, Subcommand)]
enum ConfigAction {
    /// 显示当前生效的配置
    Show(ConfigShowArgs),
    /// 修改配置项并写回配置文件
    Set(ConfigSetArgs),
}

#[derive(Debug, Args)]
struct ConfigShowArgs {
    /// 以 JSON 输出
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct ConfigSetArgs {
    /// 设置 eucli-release 可执行文件（传空字符串清除）
    #[arg(long = "eucli-release-bin", value_name = "PATH")]
    eucli_release_bin: Option<String>,
    /// 设置 eucli-run 可执行文件（传空字符串清除）
    #[arg(long = "eucli-run-bin", value_name = "PATH")]
    eucli_run_bin: Option<String>,
    /// 设置商店包外部输出根目录（传空字符串清除）
    #[arg(long = "store-out-dir", value_name = "DIR")]
    store_out_dir: Option<String>,
}

/// Mutually exclusive application addressing shared by pack / verify / publish.
#[derive(Debug, Args)]
#[command(group(
    ArgGroup::new("app_source")
        .required(true)
        .args(["app_dir", "app"])
))]
struct AppSourceArgs {
    /// 应用根目录（支持直接指向 CF 分支工作树；与 publish --build 互斥）
    #[arg(long = "app-dir", value_name = "DIR")]
    app_dir: Option<PathBuf>,
    /// 已登记的应用 id（通过 eucli-run 解析主仓库目录）
    #[arg(long, value_name = "ID")]
    app: Option<String>,
}

#[derive(Debug, Args)]
struct PackArgs {
    #[command(flatten)]
    source: AppSourceArgs,
    /// 应用产出的原始 ZIP
    #[arg(long, value_name = "RAW_ZIP")]
    input: PathBuf,
    /// 商店包形态
    #[arg(long, value_enum, default_value_t = PackageFormArg::Archive)]
    form: PackageFormArg,
    /// 产出目录（默认取配置的 store_out_dir/<app_id> 或 <配置目录>/dist/<app_id>；相对路径按当前目录解析）
    #[arg(long = "out-dir", value_name = "DIR")]
    out_dir: Option<PathBuf>,
    /// 以 JSON 输出
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct VerifyArgs {
    #[command(flatten)]
    source: AppSourceArgs,
    /// 待校验的商店包（默认取外部商店包产出目录最新成品）
    #[arg(long, value_name = "ZIP")]
    zip: Option<PathBuf>,
    /// 本地商店目录 JSON，用于比对条目
    #[arg(long, value_name = "LOCAL_CATALOG")]
    catalog: Option<PathBuf>,
    /// 以 JSON 输出
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct PublishArgs {
    #[command(flatten)]
    source: AppSourceArgs,
    /// 待发布商店包（默认取外部商店包产出目录最新成品）
    #[arg(long, value_name = "ZIP")]
    zip: Option<PathBuf>,
    /// 发布前先调用 eucli-run 在已登记目录执行打包动作并封装商店包（仅配合 --app 使用，与 --zip / --app-dir 互斥）
    #[arg(long, conflicts_with = "zip")]
    build: bool,
    /// 配合 --build 指定商店包产出目录（默认取外部产出目录，与 --zip 互斥）
    #[arg(long = "out-dir", value_name = "DIR", conflicts_with = "zip")]
    out_dir: Option<PathBuf>,
    /// 配合 --build 使用的 eucli-run 动作名（默认 package）
    #[arg(
        long = "build-action",
        default_value = "package",
        value_name = "ACTION"
    )]
    build_action: String,
    /// 配合 --build 在发布结束后调用的 eucli-run 收尾钩子（默认 package-cleanup；本工具不自行开 CF 分支，应用未声明则静默跳过，传空串禁用）
    #[arg(
        long = "cleanup-action",
        default_value = "package-cleanup",
        value_name = "ACTION",
        conflicts_with = "zip"
    )]
    cleanup_action: String,
    /// 目标 GitHub Release 仓库（owner/repo；省略时自动从应用目录的 git origin 解析）
    #[arg(long = "release-repo", value_name = "OWNER/REPO")]
    release_repo: Option<String>,
    /// 覆盖已存在的发布
    #[arg(long)]
    force: bool,
    /// 只预演，不写远程
    #[arg(long = "dry-run")]
    dry_run: bool,
    /// 以 JSON 输出
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
#[command(group(
    ArgGroup::new("unpublish_target")
        .required(true)
        .args(["id", "app_dir", "app"])
))]
struct UnpublishArgs {
    /// 直接指定应用 id
    #[arg(long, value_name = "ID")]
    id: Option<String>,
    /// 应用根目录
    #[arg(long = "app-dir", value_name = "DIR")]
    app_dir: Option<PathBuf>,
    /// 已登记的应用 id（通过 eucli-run 解析目录）
    #[arg(long, value_name = "ID")]
    app: Option<String>,
    /// 只预演，不写远程
    #[arg(long = "dry-run")]
    dry_run: bool,
    /// 以 JSON 输出
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct CheckDepsArgs {
    /// 只检查单个应用目录
    #[arg(long = "app-dir", value_name = "DIR", conflicts_with = "registry")]
    app_dir: Option<PathBuf>,
    /// 本地注册表（eucli-run v1 registry.json 或旧版 app-registry.json）
    #[arg(long, value_name = "PATH")]
    registry: Option<PathBuf>,
    /// 以 JSON 输出
    #[arg(long)]
    json: bool,
}

/// Store package form exposed on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum PackageFormArg {
    /// 确定性 ZIP 成品
    Archive,
    /// 散装目录
    Exploded,
}

impl From<PackageFormArg> for PackageForm {
    fn from(value: PackageFormArg) -> Self {
        match value {
            PackageFormArg::Archive => PackageForm::Archive,
            PackageFormArg::Exploded => PackageForm::Exploded,
        }
    }
}

/// Resolved global context shared by every subcommand.
struct Session {
    config_path: PathBuf,
    config: FwConfig,
    index_repo: String,
    index_branch: String,
    index_file: String,
    eucli_run_registry: Option<PathBuf>,
}

impl Session {
    fn load(global: &GlobalArgs) -> Result<Self> {
        let config_path = config::resolve_config_path(global.config.as_deref())?;
        let config = config::load_config(&config_path)?;
        let raw_index_repo = global
            .index_repo
            .as_deref()
            .map(str::trim)
            .unwrap_or(config.index_repo.as_str());
        let raw_index_branch = global
            .index_branch
            .as_deref()
            .map(str::trim)
            .unwrap_or(config.index_branch.as_str());
        let raw_index_file = global
            .index_file
            .as_deref()
            .unwrap_or(config.index_file.as_str());
        let (index_repo, index_branch, index_file) =
            config::validate_index_settings(raw_index_repo, raw_index_branch, raw_index_file)?;
        Ok(Self {
            config_path,
            config,
            index_repo,
            index_branch,
            index_file,
            eucli_run_registry: global.eucli_run_registry.clone(),
        })
    }

    fn run_client(&self) -> CliEucliRunClient {
        CliEucliRunClient::new(self.config.eucli_run_bin.clone().unwrap_or_default())
    }

    fn release_client(&self) -> CliEucliReleaseClient {
        CliEucliReleaseClient::new()
    }

    /// Configured `eucli-release` executable; an empty value means "resolve from PATH".
    fn release_bin(&self) -> String {
        self.config.eucli_release_bin.clone().unwrap_or_default()
    }

    /// Default external store package directory `<store_out_dir>/<app_id>`
    /// (or `<config_dir>/dist/<app_id>` when no override is configured).
    fn default_store_out_dir(&self, app_id: &str) -> Result<PathBuf> {
        config::resolve_store_out_dir(&self.config_path, &self.config, app_id)
    }

    fn resolve_app_dir(&self, source: &AppSourceArgs) -> Result<PathBuf> {
        if let Some(app_dir) = &source.app_dir {
            return Ok(app_dir.clone());
        }
        match &source.app {
            Some(app_id) => self
                .run_client()
                .resolve_app_dir(app_id, self.eucli_run_registry.as_deref()),
            None => Err(FwReleaseError::Validation(
                "必须提供 --app-dir 或 --app".to_string(),
            )),
        }
    }
}

fn dispatch(cli: Cli) -> Result<i32> {
    let session = Session::load(&cli.global)?;
    match cli.command {
        Command::Config(action) => run_config(&session, &cli.global, action),
        Command::Pack(args) => run_pack(&session, &args),
        Command::Verify(args) => run_verify(&session, &args),
        Command::Publish(args) => run_publish(&session, &args),
        Command::Unpublish(args) => run_unpublish(&session, &args),
        Command::CheckDeps(args) => run_check_deps(&session, &args),
    }
}

fn run_config(session: &Session, global: &GlobalArgs, action: ConfigAction) -> Result<i32> {
    match action {
        ConfigAction::Show(args) => {
            if args.json {
                print_json(&serde_json::json!({
                    "configPath": session.config_path.to_string_lossy(),
                    "config": &session.config,
                }))?;
            } else {
                let mut out = String::new();
                let _ = writeln!(out, "配置文件：{}", session.config_path.display());
                let _ = writeln!(out, "index_repo：{}", session.config.index_repo);
                let _ = writeln!(out, "index_branch：{}", session.config.index_branch);
                let _ = writeln!(out, "index_file：{}", session.config.index_file);
                let _ = writeln!(
                    out,
                    "eucli_release_bin：{}",
                    or_unset(session.config.eucli_release_bin.as_deref())
                );
                let _ = writeln!(
                    out,
                    "eucli_run_bin：{}",
                    or_unset(session.config.eucli_run_bin.as_deref())
                );
                let _ = writeln!(
                    out,
                    "store_out_dir：{}",
                    or_unset(session.config.store_out_dir.as_deref())
                );
                print_text(out.trim_end())?;
            }
            Ok(0)
        }
        ConfigAction::Set(args) => {
            let mut config = session.config.clone();
            if global.index_repo.is_some() {
                config.index_repo = session.index_repo.clone();
            }
            if global.index_branch.is_some() {
                config.index_branch = session.index_branch.clone();
            }
            if global.index_file.is_some() {
                config.index_file = session.index_file.clone();
            }
            if let Some(value) = &args.eucli_release_bin {
                config.eucli_release_bin = optional_trimmed(value);
            }
            if let Some(value) = &args.eucli_run_bin {
                config.eucli_run_bin = optional_trimmed(value);
            }
            if let Some(value) = &args.store_out_dir {
                config.store_out_dir = optional_trimmed(value);
            }
            config::save_config(&session.config_path, &config)?;
            print_text(&format!("已写入配置：{}", session.config_path.display()))?;
            Ok(0)
        }
    }
}

fn run_pack(session: &Session, args: &PackArgs) -> Result<i32> {
    let app_dir = session.resolve_app_dir(&args.source)?;
    let protocol_dir = manifest::locate_protocol_dir(&app_dir)?;
    let facts = manifest::load_manifest_facts(&protocol_dir)?;
    let out_dir = match &args.out_dir {
        Some(dir) => dir.clone(),
        None => session.default_store_out_dir(&facts.id)?,
    };
    let result = packager::pack_store_package(&app_dir, &args.input, args.form.into(), &out_dir)?;
    if args.json {
        print_json(&result)?;
    } else {
        let mut out = String::new();
        let _ = writeln!(out, "已生成商店包：{}", result.path.display());
        if let Some(sha256) = &result.sha256 {
            let _ = writeln!(out, "sha256：{sha256}");
        }
        if let Some(size_bytes) = result.size_bytes {
            let _ = writeln!(out, "sizeBytes：{size_bytes}");
        }
        print_text(out.trim_end())?;
    }
    Ok(0)
}

fn run_verify(session: &Session, args: &VerifyArgs) -> Result<i32> {
    let app_dir = session.resolve_app_dir(&args.source)?;
    let zip_path = match &args.zip {
        Some(path) => path.clone(),
        None => {
            let protocol_dir = manifest::locate_protocol_dir(&app_dir)?;
            let facts = manifest::load_manifest_facts(&protocol_dir)?;
            verify::latest_artifact_in_dir(&session.default_store_out_dir(&facts.id)?)?
        }
    };
    let result = verify::verify_store_package(&app_dir, &zip_path, args.catalog.as_deref())?;
    if args.json {
        print_json(&result)?;
    } else {
        let mut out = String::new();
        let _ = writeln!(out, "校验通过：{} v{}", result.app_id, result.version);
        let _ = writeln!(out, "成品：{}", result.artifact.path.display());
        let _ = writeln!(out, "sha256：{}", result.artifact.sha256);
        let _ = writeln!(out, "sizeBytes：{}", result.artifact.size_bytes);
        for check in &result.checks {
            match &check.detail {
                Some(detail) => {
                    let _ = writeln!(out, "  [通过] {}（{detail}）", check.name);
                }
                None => {
                    let _ = writeln!(out, "  [通过] {}", check.name);
                }
            }
        }
        if let Some(catalog) = &result.catalog {
            let _ = writeln!(
                out,
                "目录条目：{} v{}（{}）",
                catalog.id, catalog.version, catalog.download_url
            );
        }
        print_text(out.trim_end())?;
    }
    Ok(0)
}

fn run_publish(session: &Session, args: &PublishArgs) -> Result<i32> {
    let app_dir = session.resolve_app_dir(&args.source)?;
    let protocol_dir = manifest::locate_protocol_dir(&app_dir)?;
    let facts = manifest::load_manifest_facts(&protocol_dir)?;
    let explicit_release_repo = args
        .release_repo
        .as_deref()
        .map(common::parse_github_owner_repo)
        .transpose()?;

    if !args.build {
        let zip_path = resolve_publish_artifact(session, args, &facts)?;
        return publish_store_package(
            session,
            args,
            &app_dir,
            &facts,
            &zip_path,
            explicit_release_repo.as_deref(),
        );
    }

    if args.source.app_dir.is_some() {
        return Err(FwReleaseError::Validation(
            "--build 不能与 --app-dir 混用：--build 会通过 eucli-run 在已登记的主仓库目录执行打包，不会编译 --app-dir 指定的分支目录。若要在 CF 分支工作树发布，请先在该分支目录自行编译出原始 ZIP，再依次执行 pack --app-dir <DIR> --input <ZIP> 与 publish --app-dir <DIR>（不要加 --build）；若要发布已登记的主分支，请改用 --app <ID> --build".to_string(),
        ));
    }

    let build_action = args.build_action.trim();
    if build_action.is_empty() {
        return Err(FwReleaseError::Validation(
            "--build-action 不能为空".to_string(),
        ));
    }
    let repo_id = args.source.app.as_deref().ok_or_else(|| {
        FwReleaseError::Validation("--build 必须配合 --app <ID> 使用".to_string())
    })?;
    // Fail fast before running an expensive build if the source repo cannot be resolved.
    let resolved_release_repo = match explicit_release_repo {
        Some(repo) => repo,
        None => common::resolve_git_origin_repo(&app_dir)?,
    };
    let receipt = session.run_client().run_action_json(
        repo_id,
        build_action,
        session.eucli_run_registry.as_deref(),
    )?;
    let cleanup_branch = runner::extract_optional_artifact_field(&receipt, "branch");

    // Everything after a successful build is best-effort wrapped so the
    // application's cleanup action still runs when publishing fails midway.
    let main_result = (|| -> Result<i32> {
        let raw_zip = runner::extract_artifact_path(&receipt, &app_dir)?;
        let out_dir = match &args.out_dir {
            Some(dir) => dir.clone(),
            None => session.default_store_out_dir(&facts.id)?,
        };
        let packed =
            packager::pack_store_package(&app_dir, &raw_zip, PackageForm::Archive, &out_dir)?;
        publish_store_package(
            session,
            args,
            &app_dir,
            &facts,
            &packed.path,
            Some(&resolved_release_repo),
        )
    })();

    let cleanup_action = args.cleanup_action.trim();
    match main_result {
        Ok(code) => {
            run_publish_cleanup(session, repo_id, cleanup_action, cleanup_branch.as_deref())?;
            Ok(code)
        }
        Err(main_err) => {
            if let Err(cleanup_err) =
                run_publish_cleanup(session, repo_id, cleanup_action, cleanup_branch.as_deref())
            {
                eprintln!("警告：发布失败后的收尾动作执行失败：{cleanup_err}");
            }
            Err(main_err)
        }
    }
}

/// Resolve the store package to publish when `--build` is not used.
///
/// Uses the explicit `--zip` or the newest artifact in the external store
/// output directory.
fn resolve_publish_artifact(
    session: &Session,
    args: &PublishArgs,
    facts: &manifest::ManifestFacts,
) -> Result<PathBuf> {
    match &args.zip {
        Some(path) => Ok(path.clone()),
        None => verify::latest_artifact_in_dir(&session.default_store_out_dir(&facts.id)?),
    }
}

/// Verify an existing store package offline, then upload it through
/// stateless `eucli-release` and print the protocol summary.
fn publish_store_package(
    session: &Session,
    args: &PublishArgs,
    app_dir: &Path,
    facts: &manifest::ManifestFacts,
    zip_path: &Path,
    pre_resolved_release_repo: Option<&str>,
) -> Result<i32> {
    let version = common::read_version(app_dir, &facts.version_source)?;
    let icon = common::build_catalog_icon(app_dir, &facts.icon)?;
    let verified = verify::verify_store_package(app_dir, zip_path, None)?;
    let release_repo = match pre_resolved_release_repo {
        Some(repo) => repo.to_string(),
        None => common::resolve_git_origin_repo(app_dir)?,
    };

    let entry = catalog::build_fw_catalog_entry(facts, &version, &icon);
    let entry_file = write_entry_temp_file(&entry)?;

    let request = ReleasePublishRequest {
        release_bin: session.release_bin(),
        release_repo: release_repo.clone(),
        index_repo: session.index_repo.clone(),
        index_branch: session.index_branch.clone(),
        index_file: session.index_file.clone(),
        id: facts.id.clone(),
        version: version.clone(),
        asset: verified.artifact.path.clone(),
        entry_json_path: entry_file.path().to_path_buf(),
        force: args.force,
        dry_run: args.dry_run,
    };
    // The temporary entry file must stay alive until `eucli-release` returns.
    let response = session.release_client().publish(&request)?;
    drop(entry_file);

    if args.json {
        print_json(&response)?;
    } else {
        let mut out = String::new();
        let action = if args.dry_run {
            "发布预演完成"
        } else {
            "发布完成"
        };
        let _ = writeln!(
            out,
            "{action}：{} v{} → {release_repo}（索引：{}@{} {}）",
            facts.id, version, session.index_repo, session.index_branch, session.index_file
        );
        let _ = writeln!(out, "成品：{}", verified.artifact.path.display());
        let _ = writeln!(out, "sha256：{}", verified.artifact.sha256);
        let _ = writeln!(out, "sizeBytes：{}", verified.artifact.size_bytes);
        print_text(out.trim_end())?;
    }
    Ok(0)
}

/// Run the optional cleanup action declared by the application after a
/// `--build` publish, regardless of the publish outcome.
///
/// An empty action disables cleanup; an application that does not declare the
/// action is skipped silently so plain repositories keep working unchanged.
fn run_publish_cleanup(
    session: &Session,
    repo_id: &str,
    cleanup_action: &str,
    cleanup_branch: Option<&str>,
) -> Result<()> {
    if cleanup_action.is_empty() {
        return Ok(());
    }
    let actions = session
        .run_client()
        .list_actions_json(repo_id, session.eucli_run_registry.as_deref())?;
    if !runner::has_action(&actions, cleanup_action) {
        return Ok(());
    }
    let extra_args: Vec<String> = cleanup_branch.map(str::to_string).into_iter().collect();
    session.run_client().run_action_json_with_args(
        repo_id,
        cleanup_action,
        &extra_args,
        session.eucli_run_registry.as_deref(),
    )?;
    Ok(())
}

fn run_unpublish(session: &Session, args: &UnpublishArgs) -> Result<i32> {
    let app_id = resolve_unpublish_id(session, args)?;
    let request = ReleaseUnpublishRequest {
        release_bin: session.release_bin(),
        index_repo: session.index_repo.clone(),
        index_branch: session.index_branch.clone(),
        index_file: session.index_file.clone(),
        id: app_id.clone(),
        dry_run: args.dry_run,
    };
    let response = session.release_client().unpublish(&request)?;
    if args.json {
        print_json(&response)?;
    } else {
        let action = if args.dry_run {
            "下架预演完成"
        } else {
            "下架完成"
        };
        print_text(&format!(
            "{action}：{app_id} → {}@{} {}",
            session.index_repo, session.index_branch, session.index_file
        ))?;
    }
    Ok(0)
}

fn resolve_unpublish_id(session: &Session, args: &UnpublishArgs) -> Result<String> {
    if let Some(raw_id) = &args.id {
        return validate_app_id(raw_id);
    }
    let app_dir = match (&args.app_dir, &args.app) {
        (Some(app_dir), _) => app_dir.clone(),
        (None, Some(app_id)) => session
            .run_client()
            .resolve_app_dir(app_id, session.eucli_run_registry.as_deref())?,
        (None, None) => {
            return Err(FwReleaseError::Validation(
                "必须提供 --id、--app-dir 或 --app".to_string(),
            ))
        }
    };
    let protocol_dir = manifest::locate_protocol_dir(&app_dir)?;
    let facts = manifest::load_manifest_facts(&protocol_dir)?;
    Ok(facts.id)
}

fn validate_app_id(raw_id: &str) -> Result<String> {
    let app_id = raw_id.trim();
    if !is_safe_id(app_id) {
        return Err(FwReleaseError::Validation(format!(
            "应用 id 不合法：{raw_id}"
        )));
    }
    Ok(app_id.to_string())
}

fn run_check_deps(session: &Session, args: &CheckDepsArgs) -> Result<i32> {
    let candidates = collect_candidates(session, args)?;
    let reports = deps::check_dependency_parity(&candidates)?;
    if args.json {
        print_json(&reports)?;
    } else {
        print_dependency_reports(&reports)?;
    }
    let blocking = reports.iter().any(|report| {
        matches!(
            report.status,
            AppDepStatus::Failing | AppDepStatus::Unavailable
        )
    });
    Ok(if blocking { 1 } else { 0 })
}

fn collect_candidates(session: &Session, args: &CheckDepsArgs) -> Result<Vec<AppDepCandidate>> {
    if let Some(app_dir) = &args.app_dir {
        return Ok(vec![candidate_from_dir(
            app_name_for_dir(app_dir),
            app_dir.clone(),
        )]);
    }
    if let Some(registry_path) = &args.registry {
        return candidates_from_registry(registry_path);
    }
    candidates_from_registered_apps(session)
}

fn app_name_for_dir(app_dir: &Path) -> String {
    app_dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| app_dir.to_string_lossy().into_owned())
}

fn candidate_from_dir(app_name: String, app_dir: PathBuf) -> AppDepCandidate {
    let unavailable_reason = if app_dir.is_dir() {
        None
    } else {
        Some(format!("应用目录不存在：{}", app_dir.display()))
    };
    AppDepCandidate {
        app_name,
        app_dir,
        unavailable_reason,
    }
}

fn candidates_from_registry(registry_path: &Path) -> Result<Vec<AppDepCandidate>> {
    let text = fs::read_to_string(registry_path).map_err(|error| {
        FwReleaseError::io(
            format!("读取注册表失败：{}", registry_path.display()),
            error,
        )
    })?;
    let document: Value = serde_json::from_str(&text)
        .map_err(|error| FwReleaseError::Validation(format!("解析注册表失败：{error}")))?;
    let object = document
        .as_object()
        .ok_or_else(|| FwReleaseError::Validation("注册表必须是 JSON 对象".to_string()))?;
    if object.contains_key("repos") {
        return registry_v1_candidates(object);
    }
    if object.contains_key("apps") {
        return legacy_registry_candidates(object);
    }
    Err(FwReleaseError::Validation(
        "注册表缺少 repos 或 apps 字段".to_string(),
    ))
}

fn registry_v1_candidates(object: &Map<String, Value>) -> Result<Vec<AppDepCandidate>> {
    if object.get("version").and_then(Value::as_u64) != Some(1) {
        return Err(FwReleaseError::Validation(
            "注册表 version 必须为 1".to_string(),
        ));
    }
    let repos = object
        .get("repos")
        .and_then(Value::as_object)
        .ok_or_else(|| FwReleaseError::Validation("注册表 repos 必须是对象".to_string()))?;
    let mut candidates = Vec::with_capacity(repos.len());
    for app_name in sorted_keys(repos) {
        let entry = repos[app_name].as_object().ok_or_else(|| {
            FwReleaseError::Validation(format!("注册表条目必须是对象：{app_name}"))
        })?;
        let path = entry
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .ok_or_else(|| {
                FwReleaseError::Validation(format!("注册表条目缺少 path：{app_name}"))
            })?;
        candidates.push(candidate_from_dir(
            app_name.to_string(),
            PathBuf::from(path),
        ));
    }
    Ok(candidates)
}

fn legacy_registry_candidates(object: &Map<String, Value>) -> Result<Vec<AppDepCandidate>> {
    let apps = object
        .get("apps")
        .and_then(Value::as_object)
        .ok_or_else(|| FwReleaseError::Validation("注册表 apps 必须是对象".to_string()))?;
    let mut candidates = Vec::with_capacity(apps.len());
    for app_name in sorted_keys(apps) {
        let path = apps[app_name]
            .as_str()
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .ok_or_else(|| {
                FwReleaseError::Validation(format!("注册表应用路径必须是字符串：{app_name}"))
            })?;
        candidates.push(candidate_from_dir(
            app_name.to_string(),
            PathBuf::from(path),
        ));
    }
    Ok(candidates)
}

fn sorted_keys(object: &Map<String, Value>) -> Vec<&str> {
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    keys
}

fn candidates_from_registered_apps(session: &Session) -> Result<Vec<AppDepCandidate>> {
    let listed = session
        .run_client()
        .list_apps_json(session.eucli_run_registry.as_deref())?;
    let items = listed.as_array().ok_or_else(|| {
        FwReleaseError::Runner("eucli-run list --json 没有返回 JSON 数组".to_string())
    })?;
    let mut candidates = Vec::with_capacity(items.len());
    for item in items {
        let app_name = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| FwReleaseError::Runner("eucli-run list 条目缺少 id".to_string()))?;
        let raw_path = item
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let healthy = item.get("ok").and_then(Value::as_bool).unwrap_or(true);
        let mut candidate = candidate_from_dir(app_name.to_string(), PathBuf::from(&raw_path));
        if !healthy {
            let detail = item
                .get("error")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|detail| !detail.is_empty())
                .unwrap_or("登记不可用");
            candidate.unavailable_reason = Some(detail.to_string());
        } else if raw_path.is_empty() {
            candidate.unavailable_reason = Some("登记缺少应用目录".to_string());
        }
        candidates.push(candidate);
    }
    candidates.sort_by(|left, right| left.app_name.cmp(&right.app_name));
    Ok(candidates)
}

fn print_dependency_reports(reports: &[AppDepReport]) -> Result<()> {
    let mut out = String::new();
    let _ = writeln!(out, "依赖版本一致性：{} 个应用", reports.len());
    for report in reports {
        let _ = writeln!(
            out,
            "  {} {}  {}",
            dependency_status_label(report.status),
            report.app_name,
            dependency_report_detail(report)
        );
    }
    print_text(out.trim_end())
}

fn dependency_status_label(status: AppDepStatus) -> &'static str {
    match status {
        AppDepStatus::Ok => "[一致]  ",
        AppDepStatus::Loose => "[警告]  ",
        AppDepStatus::Failing => "[失败]  ",
        AppDepStatus::Skipped => "[跳过]  ",
        AppDepStatus::Unavailable => "[不可用]",
    }
}

fn dependency_report_detail(report: &AppDepReport) -> String {
    match report.status {
        AppDepStatus::Failing => report
            .entries
            .iter()
            .filter(|entry| entry.status == DepEntryStatus::Drift)
            .map(describe_drift_entry)
            .collect::<Vec<_>>()
            .join("；"),
        AppDepStatus::Loose => report
            .entries
            .iter()
            .filter(|entry| entry.status == DepEntryStatus::Loose)
            .map(describe_loose_entry)
            .collect::<Vec<_>>()
            .join("；"),
        AppDepStatus::Ok => report
            .entries
            .iter()
            .map(|entry| {
                format!(
                    "{} {} ↔ {}",
                    entry.package_name,
                    or_not_installed(&entry.installed_version),
                    entry.crate_version
                )
            })
            .collect::<Vec<_>>()
            .join("；"),
        AppDepStatus::Skipped | AppDepStatus::Unavailable => report.detail.clone(),
    }
}

fn describe_drift_entry(entry: &DepEntry) -> String {
    let suggested = entry.suggested_range.as_deref().unwrap_or("（未知）");
    format!(
        "{} 已装 {} ↔ Rust {} {}，建议 {suggested}",
        entry.package_name,
        or_not_installed(&entry.installed_version),
        entry.crate_name,
        entry.crate_version
    )
}

fn describe_loose_entry(entry: &DepEntry) -> String {
    let suggested = entry.suggested_range.as_deref().unwrap_or("（未知）");
    format!(
        "{} 区间 {} 允许漂到别的次版本，建议 {suggested}",
        entry.package_name, entry.declared_range
    )
}

fn or_not_installed(installed_version: &str) -> &str {
    if installed_version.trim().is_empty() {
        "未安装"
    } else {
        installed_version
    }
}

fn or_unset(value: Option<&str>) -> &str {
    value.unwrap_or("（未设置）")
}

fn optional_trimmed(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn write_entry_temp_file(entry: &Value) -> Result<tempfile::NamedTempFile> {
    let mut file = tempfile::NamedTempFile::new()
        .map_err(|error| FwReleaseError::io("创建临时商店条目文件失败", error))?;
    serde_json::to_writer(&mut file, entry)
        .map_err(|error| FwReleaseError::Validation(format!("序列化商店条目失败：{error}")))?;
    file.flush()
        .map_err(|error| FwReleaseError::io("写入临时商店条目文件失败", error))?;
    Ok(file)
}

fn print_json<T: Serialize>(value: &T) -> Result<()> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|error| FwReleaseError::Validation(format!("序列化 JSON 输出失败：{error}")))?;
    print_text(&text)
}

fn print_text(text: &str) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{text}").map_err(|error| FwReleaseError::io("写入标准输出失败", error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }
}
