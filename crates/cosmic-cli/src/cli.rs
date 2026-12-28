//! 命令行参数定义。

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

/// cosmic-dev-tool 命令行。
#[derive(Parser, Clone)]
#[command(
    name = "cosmic-dev-tool",
    version,
    about = "苍穹开发辅助工具：环境、工作区、元数据、SQL、Lib 源码与 Monitor Eye 日志",
    disable_help_subcommand = true
)]
/// 命令行全局参数与子命令。
pub struct Cli {
    /// 环境 id；缺省按 workspace → defaultEnv 解析。
    #[arg(long, global = true, value_name = "id")]
    pub env: Option<String>,
    /// 工作区路径。
    #[arg(long, global = true, value_name = "path")]
    pub workspace: Option<PathBuf>,
    /// 输出到文件（JSON 写完整信封；metadata XML 写原始 XML）。
    #[arg(long, global = true, value_name = "path")]
    pub output: Option<PathBuf>,
    /// 与 --output 联用：JSON 模式 stdout 仅输出文件摘要，完整信封写入文件。
    #[arg(long = "output-summary", global = true)]
    pub output_summary: bool,
    /// 覆盖 config.json。
    #[arg(long, global = true, value_name = "path")]
    pub config: Option<PathBuf>,
    /// debug 日志到 stderr。
    #[arg(long, global = true)]
    pub verbose: bool,
    /// 不输出进度。
    #[arg(long, global = true)]
    pub quiet: bool,
    /// 不输出进度（CI）。
    #[arg(long = "no-progress", global = true)]
    pub no_progress: bool,
    /// 子命令。
    #[command(subcommand)]
    pub command: Command,
    /// 会话 Cookie（`name=value; ...`；优先级高于环境变量与凭据库）。
    #[arg(long, global = true, value_name = "cookie")]
    pub cookie: Option<String>,
    /// 从文本文件读取会话 Cookie（优先级高于 --cookie）。
    #[arg(long = "cookie-file", global = true, value_name = "path")]
    pub cookie_file: Option<PathBuf>,
    /// 外部 app_token（跳过 getAppToken.do，直接用于 login.do）。
    #[arg(long = "app-token", global = true, value_name = "token")]
    pub app_token: Option<String>,
    /// 外部 access_token（仅调试；需同时提供 --confirm-access-token 或设置 COSMIC_CONFIRM_ACCESS_TOKEN=1）。
    #[arg(long = "access-token", global = true, value_name = "token")]
    pub access_token: Option<String>,
    /// 显式确认使用外部 --access-token / COSMIC_ACCESS_TOKEN 调试令牌。
    #[arg(long = "confirm-access-token", global = true)]
    pub confirm_access_token: bool,
    /// 仅在本次进程内存中使用凭据，不写入凭据库。
    #[arg(long = "no-persist", global = true)]
    pub no_persist: bool,
    /// HTTP(S) 代理地址（优先级高于 COSMIC_PROXY 与 config.json 的 proxy）。
    #[arg(long, global = true, value_name = "url")]
    pub proxy: Option<String>,
    /// 自定义 CA 证书文件（PEM；优先级高于 COSMIC_CACERT 与 config.json 的 cacert）。
    #[arg(long, global = true, value_name = "path")]
    pub cacert: Option<PathBuf>,
    /// Monitor Eye 会话 Cookie（`name=value; ...`；优先级高于 COSMIC_MONITOR_COOKIE）。
    #[arg(long = "monitor-cookie", global = true, value_name = "cookie")]
    pub monitor_cookie: Option<String>,
    /// Monitor Eye CSRF 令牌（优先级高于 COSMIC_MONITOR_CSRF_TOKEN）。
    #[arg(long = "monitor-csrf-token", global = true, value_name = "token")]
    pub monitor_csrf_token: Option<String>,
}

/// 顶级命令。
#[derive(Subcommand, Clone)]
pub enum Command {
    /// 环境管理。
    Env(EnvCmd),
    /// 工作区管理。
    Workspace(WorkspaceCmd),
    /// 元数据。
    Metadata(MetadataCmd),
    /// SQL。
    Sql(SqlCmd),
    /// Lib。
    Lib(LibCmd),
    /// Monitor Eye 日志查询。
    Monitor(MonitorCmd),
    /// 会话鉴权凭据管理（状态、清除、导入浏览器会话 Cookie）。
    Auth(AuthCmd),
}

/// `auth` 子命令。
#[derive(Args, Clone)]
pub struct AuthCmd {
    /// 操作。
    #[command(subcommand)]
    pub action: AuthAction,
}

/// `auth` 操作。
#[derive(Subcommand, Clone)]
pub enum AuthAction {
    /// 查看当前环境的鉴权方式、会话 Cookie 与令牌缓存状态。
    Status,
    /// 清除当前环境在凭据库中缓存的会话 Cookie / app_token / access_token。
    Clear,
    /// 导入浏览器会话 Cookie 并加密缓存。
    ImportCookie(AuthImportCookieArgs),
}

/// `auth import-cookie` 参数。
#[derive(Args, Clone)]
pub struct AuthImportCookieArgs {
    /// 从标准输入读取 Cookie 头（`name=value; ...`）。
    #[arg(long, conflicts_with = "from_browser")]
    pub stdin: bool,
    /// 只读提取指定浏览器中的 Cookie：edge 或 chrome。
    #[arg(
        long = "from-browser",
        value_name = "browser",
        conflicts_with = "stdin"
    )]
    pub from_browser: Option<String>,
    /// 显式指定要导入的 Cookie 所属域名（缺省使用环境 domain 的主机名）。
    #[arg(long, value_name = "host")]
    pub domain: Option<String>,
    /// Cookie 过期时间（Unix 秒；缺省不设置本地过期时间）。
    #[arg(long = "expires-at", value_name = "epoch")]
    pub expires_at: Option<i64>,
}

/// `env` 子命令。
#[derive(Args, Clone)]
pub struct EnvCmd {
    /// 操作。
    #[command(subcommand)]
    pub action: EnvAction,
}

/// `env` 操作。
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand, Clone)]
pub enum EnvAction {
    /// 初始化配置文件（仅创建缺失的文件）。
    Init,
    /// 新增/更新环境（先验证，成功后写入）。
    Add(EnvAddArgs),
    /// 列出环境。
    List,
    /// 显示环境配置（默认脱敏 appSecret 与 monitor_password）。
    Show {
        /// 环境 id。
        #[arg(long)]
        id: String,
        /// 在输出中显示明文 appSecret 与 monitor_password（注意终端共享风险）。
        #[arg(long = "show-secrets")]
        show_secrets: bool,
    },
    /// 验证环境鉴权、元数据与 SQL。
    Test {
        /// 环境 id。
        #[arg(long)]
        id: String,
    },
    /// 自助诊断：网关 SSO、证书链、代理链路、鉴权方式与各端点连通性。
    Doctor {
        /// 环境 id；缺省按 --env / COSMIC_ENV / 工作区默认环境解析。
        #[arg(long)]
        id: Option<String>,
    },
    /// 删除环境（规划能力）。
    Remove {
        /// 环境 id。
        #[arg(long)]
        id: String,
    },
    /// 设置默认环境（规划能力）。
    Default {
        /// 环境 id。
        #[arg(long)]
        id: String,
    },
}

/// `env add` 参数。
#[derive(Args, Clone)]
pub struct EnvAddArgs {
    /// 环境 id。
    #[arg(long)]
    pub id: String,
    /// 环境名称。
    #[arg(long)]
    pub name: String,
    /// 苍穹地址（包含 /ierp）。
    #[arg(long)]
    pub domain: String,
    /// 账套 id。
    #[arg(long = "account-id")]
    pub account_id: String,
    /// 租户 id。
    #[arg(long)]
    pub tenantid: String,
    /// 应用 id。
    #[arg(long = "app-id")]
    pub app_id: Option<String>,
    /// 应用密钥（不推荐：可能被进程列表与 shell 历史记录；优先使用
    /// `--app-secret-stdin` 或环境变量 `COSMIC_APP_SECRET`）。
    #[arg(long = "app-secret", value_name = "secret")]
    pub app_secret: Option<String>,
    /// 从标准输入读取应用密钥（读取到 EOF 后去除首尾空白）。
    #[arg(long = "app-secret-stdin", conflicts_with = "app_secret")]
    pub app_secret_stdin: bool,
    /// 登录用户。
    #[arg(long)]
    pub user: Option<String>,
    /// Monitor Eye 登录用户（与苍穹应用 user 区分）。
    #[arg(long = "monitor-user")]
    pub monitor_user: Option<String>,
    /// Monitor Eye 登录密码（不推荐：可能被进程列表与 shell 历史记录；优先使用
    /// `--monitor-password-stdin` 或环境变量 `COSMIC_MONITOR_PASSWORD`）。
    #[arg(long = "monitor-password", value_name = "secret")]
    pub monitor_password: Option<String>,
    /// 从标准输入读取 Monitor Eye 密码（读取到 EOF 后去除首尾空白）。
    #[arg(long = "monitor-password-stdin", conflicts_with = "monitor_password")]
    pub monitor_password_stdin: bool,
    /// SQL API 路径。
    #[arg(long = "sql-api-url")]
    pub sql_api_url: Option<String>,
    /// JAR 目录。
    #[arg(long = "lib-dir")]
    pub lib_dir: Option<String>,
    /// 设为默认环境。
    #[arg(long = "set-default")]
    pub set_default: bool,
    /// 凭据库条目键引用（只保存引用，不保存 Cookie 明文）。
    #[arg(long = "session-cookie-ref")]
    pub session_cookie_ref: Option<String>,
    /// 标记该环境预期受 SSO 保护（缺少有效会话 Cookie 时报 AUTH_SESSION_EXPIRED）。
    #[arg(long = "session-required")]
    pub session_required: bool,
}

/// `workspace` 子命令。
#[derive(Args, Clone)]
pub struct WorkspaceCmd {
    /// 操作。
    #[command(subcommand)]
    pub action: WorkspaceAction,
}

/// `workspace` 操作。
#[derive(Subcommand, Clone)]
pub enum WorkspaceAction {
    /// 列出已注册工作区。
    List,
    /// 查询工作区关联环境。
    Show {
        /// 工作区路径。
        #[arg(long, value_name = "path")]
        path: PathBuf,
    },
    /// 新增或更新工作区。
    Add {
        /// 关联环境 id。
        #[arg(long)]
        id: String,
        /// 工作区路径。
        #[arg(long, value_name = "path")]
        path: PathBuf,
    },
    /// 删除工作区关联（规划能力）。
    Remove {
        /// 工作区路径。
        #[arg(long, value_name = "path")]
        path: PathBuf,
    },
    /// 识别项目结构（规划能力）。
    Scan {
        /// 项目根目录。
        #[arg(long, value_name = "path")]
        path: PathBuf,
    },
}

/// `metadata` 子命令。
#[derive(Args, Clone)]
pub struct MetadataCmd {
    /// 操作。
    #[command(subcommand)]
    pub action: MetadataAction,
}

/// `metadata` 操作。
#[derive(Subcommand, Clone)]
pub enum MetadataAction {
    /// 获取设计时表单元数据。
    Form(FormArgs),
    /// 获取设计时实体元数据。
    Entity(EntityArgs),
    /// 读取并解析本地元数据文件。
    Local(LocalFileArgs),
}

/// 元数据输出格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum FormatArg {
    /// 统一 JSON 树。
    Json,
    /// 原始 XML（不解析）。
    Xml,
}

/// `metadata form` 参数。
#[derive(Args, Clone)]
pub struct FormArgs {
    /// 表单/页面元数据标识。
    #[arg(long)]
    pub form: String,
    /// 输出格式。
    #[arg(long, value_enum, default_value = "json")]
    pub format: FormatArg,
    /// 仅输出精简摘要（标识、表名、dbRoute、统计等）。
    #[arg(long)]
    pub summary: bool,
}

/// `metadata entity` 参数。
#[derive(Args, Clone)]
pub struct EntityArgs {
    /// 实体元数据标识。
    #[arg(long)]
    pub entity: String,
    /// 输出格式。
    #[arg(long, value_enum, default_value = "json")]
    pub format: FormatArg,
    /// 仅输出精简摘要（标识、表名、dbRoute、统计等）。
    #[arg(long)]
    pub summary: bool,
}

/// `metadata local` 参数。
#[derive(Args, Clone)]
pub struct LocalFileArgs {
    /// 本地元数据文件路径。
    #[arg(long, value_name = "path")]
    pub file: PathBuf,
    /// 输出格式。
    #[arg(long, value_enum, default_value = "json")]
    pub format: FormatArg,
    /// 仅输出精简摘要（标识、表名、dbRoute、统计等）。
    #[arg(long)]
    pub summary: bool,
}

/// `sql` 子命令。
#[derive(Args, Clone)]
pub struct SqlCmd {
    /// 操作。
    #[command(subcommand)]
    pub action: SqlAction,
}

/// `sql` 操作。
#[derive(Subcommand, Clone)]
pub enum SqlAction {
    /// 执行只读查询。
    Query(SqlQueryArgs),
    /// 查询物理表列清单（无需手工拼接 information_schema）。
    Columns(SqlColumnsArgs),
    /// 预置 SQL 查询。
    Preset(SqlPresetArgs),
}

/// `sql query` 参数。
#[derive(Args, Clone)]
pub struct SqlQueryArgs {
    /// 数据库路由。
    #[arg(long = "db-route")]
    pub db_route: String,
    /// SQL 文本。
    #[arg(long)]
    pub sql: Option<String>,
    /// SQL 文件。
    #[arg(long, value_name = "path")]
    pub file: Option<PathBuf>,
    /// 只校验守卫，不发请求。
    #[arg(long = "dry-run")]
    pub dry_run: bool,
    /// 可重试错误（瞬时故障/限流等）的最大重试次数；0 关闭自动重试。
    #[arg(long, default_value_t = 1)]
    pub retry: u32,
    /// 最多返回行数（服务端返回后在本地截断并告警）。
    #[arg(long = "max-rows", value_name = "n")]
    pub max_rows: Option<usize>,
}

/// 表结构查询的数据库方言。
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DialectArg {
    /// MySQL / MySQL 兼容。
    #[value(name = "mysql")]
    Mysql,
    /// Oracle。
    #[value(name = "oracle")]
    Oracle,
    /// PostgreSQL。
    #[value(name = "postgres", alias = "postgresql", alias = "pg")]
    Postgres,
    /// SQL Server。
    #[value(name = "sqlserver", alias = "mssql")]
    SqlServer,
    /// 达梦 DM。
    #[value(name = "dm", alias = "dameng")]
    Dm,
}

/// `sql columns` 参数。
#[derive(Args, Clone)]
pub struct SqlColumnsArgs {
    /// 物理表名（仅字母、数字、下划线、$）。
    #[arg(long)]
    pub table: String,
    /// 数据库路由。
    #[arg(long = "db-route")]
    pub db_route: String,
    /// 数据库方言。
    #[arg(long, value_enum, default_value = "mysql")]
    pub dialect: DialectArg,
    /// 数据库 schema/owner（MySQL 缺省使用 DATABASE()）。
    #[arg(long)]
    pub schema: Option<String>,
    /// 可重试错误的最大重试次数；0 关闭自动重试。
    #[arg(long, default_value_t = 1)]
    pub retry: u32,
}

/// `sql preset` 参数。
#[derive(Args, Clone)]
pub struct SqlPresetArgs {
    /// 预置查询类型，例如 getMetaInfoByNumberOrNameLike。
    #[arg(long = "type", value_name = "type")]
    pub query_type: String,
    /// 查询关键字。
    #[arg(long)]
    pub keyword: String,
    /// 可重试错误的最大重试次数；0 关闭自动重试。
    #[arg(long, default_value_t = 1)]
    pub retry: u32,
}

/// `lib` 子命令。
#[derive(Args, Clone)]
pub struct LibCmd {
    /// 操作。
    #[command(subcommand)]
    pub action: LibAction,
}

/// `lib` 操作。
#[derive(Subcommand, Clone)]
pub enum LibAction {
    /// 建立索引。
    Init {
        /// 删除并重建（源码缓存会丢失）。
        #[arg(long)]
        force: bool,
    },
    /// 增量同步。
    Sync {
        /// 只预览差异，不写库。
        #[arg(long)]
        preview: bool,
    },
    /// 查找类。
    Find {
        /// FQCN 或简单类名。
        #[arg(long)]
        class: String,
        /// 按包名精确过滤。
        #[arg(long)]
        package: Option<String>,
        /// 按 JAR 文件名精确过滤。
        #[arg(long = "jar-name")]
        jar_name: Option<String>,
    },
    /// 获取源码。
    Source {
        /// FQCN。
        #[arg(long)]
        class: String,
        /// JAR 索引 id。
        #[arg(long = "jar-id")]
        jar_id: Option<String>,
        /// JAR 文件名。
        #[arg(long = "jar-name")]
        jar_name: Option<String>,
        /// 跳过源码缓存。
        #[arg(long)]
        force: bool,
    },
    /// 查询类的方法（规划能力）。
    Methods(LibClassQueryArgs),
    /// 查询类的字段（规划能力）。
    Fields(LibClassQueryArgs),
    /// 查询继承关系（规划能力）。
    Hierarchy(LibClassQueryArgs),
    /// 查询类引用（规划能力）。
    References(LibClassQueryArgs),
    /// 查询注解（规划能力）。
    Annotations(LibClassQueryArgs),
    /// 查询类或 JAR 依赖（规划能力）。
    Dependencies(LibClassQueryArgs),
}

/// 规划中 `lib` 结构查询的通用参数。
#[derive(Args, Clone)]
pub struct LibClassQueryArgs {
    /// FQCN。
    #[arg(long)]
    pub class: String,
    /// JAR 索引 id。
    #[arg(long = "jar-id")]
    pub jar_id: Option<String>,
    /// JAR 文件名。
    #[arg(long = "jar-name")]
    pub jar_name: Option<String>,
}

/// `monitor` 子命令。
#[derive(Args, Clone)]
pub struct MonitorCmd {
    /// 操作。
    #[command(subcommand)]
    pub action: MonitorAction,
}

/// `monitor` 操作。
#[derive(Subcommand, Clone)]
pub enum MonitorAction {
    /// 登录并建立会话（默认复用有效缓存）。
    Login(MonitorLoginArgs),
    /// 查询 Monitor Eye 日志并自动分析。
    Query(MonitorQueryArgs),
    /// 清除当前环境/账号的本地会话缓存。
    Logout,
    /// 查看当前环境/账号的会话状态。
    Status,
}

/// Monitor Eye 认证与验证码通用参数。
#[derive(Args, Clone, Default)]
pub struct MonitorAuthArgs {
    /// 忽略当前会话缓存并强制重新登录。
    #[arg(long = "force-relogin", alias = "force")]
    pub force_relogin: bool,
    /// 人工识别的验证码文本（服务端启用验证码且已获取图片时使用）。
    #[arg(long)]
    pub captcha: Option<String>,
    /// 验证码对应的 loginId（与 --captcha 联用；缺省使用本次 verifyCode 返回值）。
    #[arg(long = "login-id")]
    pub login_id: Option<String>,
    /// 验证码图片保存路径（缺省 <工具目录>/db/monitor-captcha-<env>.jpg）。
    #[arg(long = "captcha-image", value_name = "path")]
    pub captcha_image: Option<PathBuf>,
    /// 禁用自动 OCR，直接进入人工验证码流程（当前版本未内置 OCR 引擎，始终为人工流程）。
    #[arg(long = "no-ocr")]
    pub no_ocr: bool,
}

/// `monitor login` 参数。
#[derive(Args, Clone)]
pub struct MonitorLoginArgs {
    /// 认证与验证码参数。
    #[command(flatten)]
    pub auth: MonitorAuthArgs,
}

/// `monitor query` 参数。
#[derive(Args, Clone)]
pub struct MonitorQueryArgs {
    /// 认证与验证码参数。
    #[command(flatten)]
    pub auth: MonitorAuthArgs,
    /// Monitor Eye TraceId。
    #[arg(long = "trace-id", alias = "trace")]
    pub trace_id: Option<String>,
    /// 关键字（服务端无命中时去掉关键字重查并在本地做大小写不敏感过滤）。
    #[arg(long)]
    pub keyword: Option<String>,
    /// 开始时间（本地时间 UTC+8，格式 `YYYY-MM-DD HH:MM:SS`）。
    #[arg(long = "start-time", value_name = "time")]
    pub start_time: Option<String>,
    /// 未指定开始时间时查询最近多少小时，支持小数。
    #[arg(long, default_value_t = 1.0)]
    pub hours: f64,
    /// 服务端最大返回记录数。
    #[arg(long, default_value_t = 5000)]
    pub size: usize,
    /// 在输出中附带前 N 条原始日志记录（0 表示不附带）。
    #[arg(long, value_name = "n")]
    pub raw: Option<usize>,
}

/// 命令名（用于 execution.command）。
pub fn command_name(command: &Command) -> &'static str {
    match command {
        Command::Env(cmd) => match cmd.action {
            EnvAction::Init => "env.init",
            EnvAction::Add(_) => "env.add",
            EnvAction::List => "env.list",
            EnvAction::Show { .. } => "env.show",
            EnvAction::Test { .. } => "env.test",
            EnvAction::Doctor { .. } => "env.doctor",
            EnvAction::Remove { .. } => "env.remove",
            EnvAction::Default { .. } => "env.default",
        },
        Command::Workspace(cmd) => match cmd.action {
            WorkspaceAction::List => "workspace.list",
            WorkspaceAction::Show { .. } => "workspace.show",
            WorkspaceAction::Add { .. } => "workspace.add",
            WorkspaceAction::Remove { .. } => "workspace.remove",
            WorkspaceAction::Scan { .. } => "workspace.scan",
        },
        Command::Metadata(cmd) => match cmd.action {
            MetadataAction::Form(_) => "metadata.form",
            MetadataAction::Entity(_) => "metadata.entity",
            MetadataAction::Local(_) => "metadata.local",
        },
        Command::Sql(cmd) => match cmd.action {
            SqlAction::Query(_) => "sql.query",
            SqlAction::Columns(_) => "sql.columns",
            SqlAction::Preset(_) => "sql.preset",
        },
        Command::Lib(cmd) => match cmd.action {
            LibAction::Init { .. } => "lib.init",
            LibAction::Sync { .. } => "lib.sync",
            LibAction::Find { .. } => "lib.find",
            LibAction::Source { .. } => "lib.source",
            LibAction::Methods(_) => "lib.methods",
            LibAction::Fields(_) => "lib.fields",
            LibAction::Hierarchy(_) => "lib.hierarchy",
            LibAction::References(_) => "lib.references",
            LibAction::Annotations(_) => "lib.annotations",
            LibAction::Dependencies(_) => "lib.dependencies",
        },
        Command::Monitor(cmd) => match cmd.action {
            MonitorAction::Login(_) => "monitor.login",
            MonitorAction::Query(_) => "monitor.query",
            MonitorAction::Logout => "monitor.logout",
            MonitorAction::Status => "monitor.status",
        },
        Command::Auth(cmd) => match cmd.action {
            AuthAction::Status => "auth.status",
            AuthAction::Clear => "auth.clear",
            AuthAction::ImportCookie(_) => "auth.import-cookie",
        },
    }
}
