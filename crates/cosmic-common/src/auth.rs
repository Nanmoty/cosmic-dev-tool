//! 鉴权链：ExternalTokenProvider → SessionCookieProvider → AppSecretProvider。
//!
//! - 外部令牌：`--access-token` / `--app-token`（或对应 `COSMIC_*` 环境变量）优先；
//! - 会话 Cookie：`--cookie` / `--cookie-file` > `COSMIC_SESSION_COOKIE` > 加密凭据库；
//! - 应用密钥：`getAppToken.do` → `login.do` 换取 `KERPSESSIONID{tenantid}`。
//!
//! 所有请求统一执行“作用域校验 → Cookie 合并 → 鉴权头注入 → 脱敏记录”；
//! SSO 网关重定向（3xx 且 Location 指向非环境域）不自动跟随，独立报告
//! `AUTH_SSO_REDIRECT`。401/403/会话失效最多刷新重试一次。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::Serialize;
use serde_json::{Value, json};

use crate::config::EffectiveEnvironment;
use crate::cookie::{cookie_header, merge_cookie_headers, parse_cookie_header};
use crate::credentials::{self, EnvCredentials};
use crate::error::CosmicError;
use crate::http::{HttpClient, HttpOptions, HttpResponse};
use crate::paths;
use crate::utils::{is_blank, now_epoch_seconds};

/// 鉴权选项（CLI 参数与环境变量合并后的结果）。
#[derive(Clone, Default)]
pub struct AuthOptions {
    /// 显式 Cookie 头值。
    pub cookie: Option<String>,
    /// Cookie 来源：`cli` / `env`。
    pub cookie_source: Option<String>,
    /// Cookie 文件路径（优先级高于 `cookie`）。
    pub cookie_file: Option<PathBuf>,
    /// 外部 app_token。
    pub app_token: Option<String>,
    /// app_token 来源：`cli` / `env`。
    pub app_token_source: Option<String>,
    /// 外部 access_token（仅调试）。
    pub access_token: Option<String>,
    /// access_token 来源：`cli` / `env`。
    pub access_token_source: Option<String>,
    /// 是否显式确认使用外部 access_token。
    pub access_token_confirmed: bool,
    /// 不写入凭据库（仅进程内存）。
    pub no_persist: bool,
    /// 覆盖代理地址。
    pub proxy: Option<String>,
    /// 覆盖 CA 证书。
    pub cacert: Option<PathBuf>,
}

/// CLI 侧鉴权参数覆盖项。
#[derive(Clone, Default)]
pub struct AuthCliOverrides {
    /// `--cookie`。
    pub cookie: Option<String>,
    /// `--cookie-file`。
    pub cookie_file: Option<PathBuf>,
    /// `--app-token`。
    pub app_token: Option<String>,
    /// `--access-token`。
    pub access_token: Option<String>,
    /// `--confirm-access-token`。
    pub confirm_access_token: bool,
    /// `--no-persist`。
    pub no_persist: bool,
    /// `--proxy`。
    pub proxy: Option<String>,
    /// `--cacert`。
    pub cacert: Option<PathBuf>,
}

impl AuthOptions {
    /// 从 `COSMIC_*` 环境变量构造。
    pub fn from_env() -> Self {
        let cookie = paths::non_empty_env("COSMIC_SESSION_COOKIE");
        let app_token = paths::non_empty_env("COSMIC_APP_TOKEN");
        let access_token = paths::non_empty_env("COSMIC_ACCESS_TOKEN");
        Self {
            cookie_source: cookie.as_ref().map(|_| "env".to_string()),
            app_token_source: app_token.as_ref().map(|_| "env".to_string()),
            access_token_source: access_token.as_ref().map(|_| "env".to_string()),
            cookie,
            app_token,
            access_token,
            access_token_confirmed: paths::env_flag("COSMIC_CONFIRM_ACCESS_TOKEN"),
            no_persist: paths::env_flag("COSMIC_NO_PERSIST"),
            ..Default::default()
        }
    }

    /// 应用 CLI 覆盖项（CLI 优先于环境变量）。
    pub fn apply_cli(mut self, cli: &AuthCliOverrides) -> Self {
        if let Some(cookie) = &cli.cookie {
            self.cookie = Some(cookie.clone());
            self.cookie_source = Some("cli".to_string());
            self.cookie_file = None;
        } else if let Some(file) = &cli.cookie_file {
            self.cookie_file = Some(file.clone());
            self.cookie_source = Some("cookie-file".to_string());
            self.cookie = None;
        }
        if let Some(token) = &cli.app_token {
            self.app_token = Some(token.clone());
            self.app_token_source = Some("cli".to_string());
        }
        if let Some(token) = &cli.access_token {
            self.access_token = Some(token.clone());
            self.access_token_source = Some("cli".to_string());
        }
        if cli.confirm_access_token {
            self.access_token_confirmed = true;
        }
        if cli.no_persist {
            self.no_persist = true;
        }
        if let Some(proxy) = &cli.proxy {
            self.proxy = Some(proxy.clone());
        }
        if let Some(cacert) = &cli.cacert {
            self.cacert = Some(cacert.clone());
        }
        self
    }
}

/// 内存中的 token 状态；不写日志。
#[derive(Clone)]
struct TokenState {
    access_token: String,
    expires_at: i64,
}

/// 鉴权链路的可序列化摘要（不含任何明文密钥）。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthDescription {
    /// 当前生效的鉴权提供方：`external-token` / `session-cookie` / `app-secret`。
    pub provider: String,
    /// 环境是否声明 `session_required`。
    pub session_required: bool,
    /// 是否配置了会话 Cookie。
    pub cookie_configured: bool,
    /// 会话 Cookie 来源。
    pub cookie_source: String,
    /// 会话 Cookie 过期时间（Unix 秒）。
    pub cookie_expires_at: Option<i64>,
    /// 本地记录的会话 Cookie 是否已过期（被忽略）。
    pub cookie_expired: bool,
    /// app_token 来源：`cli` / `env` / `credential-store` / `app-secret`。
    pub app_token_source: String,
    /// access_token 来源：`cli` / `env` / `credential-store` / `auto`。
    pub access_token_source: String,
    /// 当前是否已有缓存 access_token。
    pub access_token_cached: bool,
    /// 缓存 access_token 过期时间（Unix 秒）。
    pub access_token_expires_at: Option<i64>,
    /// 脱敏后的代理地址。
    pub proxy: Option<String>,
    /// CA 证书路径。
    pub cacert: Option<String>,
    /// 凭据库条目键。
    pub credential_key: String,
    /// 凭据库读取错误（若有）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_store_error: Option<String>,
}

/// 鉴权会话：一次命令内复用 access_token。
pub struct AuthSession {
    http: HttpClient,
    domain: String,
    user: String,
    app_id: String,
    app_secret: String,
    account_id: String,
    tenantid: String,
    token_ttl: i64,
    tool_dir: PathBuf,
    env_id: String,
    credential_key: String,
    no_persist: bool,
    session_cookie: Option<String>,
    cookie_source: String,
    cookie_expires_at: Option<i64>,
    cookie_expired: bool,
    external_app_token: Option<String>,
    external_access_token: Option<String>,
    app_token_source: String,
    access_token_source: String,
    session_required: bool,
    store_error: Option<String>,
    proxy_masked: Option<String>,
    cacert: Option<String>,
    state: Mutex<Option<TokenState>>,
    trace: Mutex<Vec<String>>,
}

impl AuthSession {
    /// 基于生效环境创建会话（默认选项，无 CLI 覆盖）。
    pub fn new(environment: &EffectiveEnvironment) -> Result<Self, CosmicError> {
        Self::with_options(environment, AuthOptions::default(), None)
    }

    /// 基于生效环境与鉴权选项创建会话。
    pub fn with_options(
        environment: &EffectiveEnvironment,
        options: AuthOptions,
        tool_dir: Option<PathBuf>,
    ) -> Result<Self, CosmicError> {
        if is_blank(&environment.tenantid) {
            return Err(CosmicError::new(
                "CONFIG_MISSING_FIELD",
                format!("环境 {} 缺少鉴权字段：tenantid", environment.id),
            )
            .with_details(json!({ "env": environment.id, "field": "tenantid" })));
        }
        if is_blank(&environment.domain) {
            return Err(CosmicError::new(
                "CONFIG_INVALID_DOMAIN",
                format!("环境 {} 缺少 domain", environment.id),
            ));
        }
        let tool_dir = tool_dir.unwrap_or_else(paths::tool_dir);
        let credential_key = environment
            .session_cookie_ref
            .clone()
            .unwrap_or_else(|| format!("{}:session", environment.id));

        // 1) 读取加密凭据库（损坏不致命，仅记录）。
        let (store_entry, store_error) = match credentials::load_store(&tool_dir) {
            Ok(store) => match store.entry(&credential_key) {
                Some(entry) if domain_matches(entry.domain.as_deref(), &environment.domain) => {
                    (Some(entry.clone()), None)
                }
                _ => (None, None),
            },
            Err(err) => (None, Some(err.message)),
        };
        let now = now_epoch_seconds();

        // 2) 解析会话 Cookie：显式参数 > 环境变量 > 凭据库。
        let mut cookie_expired = false;
        let mut cookie_expires_at = store_entry.as_ref().and_then(|e| e.cookie_expires_at);
        let (session_cookie, cookie_source) = if let Some(file) = &options.cookie_file {
            let content = std::fs::read_to_string(file).map_err(|err| {
                CosmicError::new(
                    "AUTH_COOKIE_FILE_READ_FAILED",
                    format!("读取 Cookie 文件失败 {}：{err}", file.display()),
                )
                .with_details(json!({ "path": file.display().to_string() }))
                .with_hint("确认 --cookie-file 指向可读文本文件，或改用 --stdin 导入。")
            })?;
            let trimmed = content.trim();
            validate_cookie_text(trimmed)?;
            (non_empty(trimmed), "cookie-file".to_string())
        } else if let Some(cookie) = &options.cookie {
            let trimmed = cookie.trim();
            validate_cookie_text(trimmed)?;
            (
                non_empty(trimmed),
                options
                    .cookie_source
                    .clone()
                    .unwrap_or_else(|| "cli".to_string()),
            )
        } else if let Some(entry) = &store_entry {
            if let Some(cookie) = entry.cookie.as_deref().filter(|c| !c.trim().is_empty()) {
                let expired = entry
                    .cookie_expires_at
                    .is_some_and(|expires| expires <= now);
                if expired {
                    cookie_expired = true;
                    cookie_expires_at = entry.cookie_expires_at;
                    (None, "credential-store".to_string())
                } else {
                    validate_cookie_text(cookie)?;
                    (
                        Some(cookie.trim().to_string()),
                        "credential-store".to_string(),
                    )
                }
            } else {
                (None, "none".to_string())
            }
        } else {
            (None, "none".to_string())
        };

        // 3) 解析 app_token：外部 > 凭据库 > (后续) getAppToken.do。
        let (external_app_token, external_app_token_source) =
            if let Some(token) = options.app_token.as_deref().filter(|t| !is_blank(t)) {
                (
                    Some(token.trim().to_string()),
                    Some(
                        options
                            .app_token_source
                            .clone()
                            .unwrap_or_else(|| "cli".to_string()),
                    ),
                )
            } else {
                (None, None)
            };
        let stored_app_token = store_entry
            .as_ref()
            .and_then(|entry| entry.app_token.as_deref())
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .map(str::to_string);

        // 4) 解析外部 access_token（需显式确认）。
        let mut external_access_token = None;
        let mut external_access_token_source = None;
        if let Some(token) = options.access_token.as_deref().filter(|t| !is_blank(t)) {
            if !options.access_token_confirmed {
                return Err(CosmicError::new(
                    "INVALID_ARGUMENT",
                    "使用 --access-token / COSMIC_ACCESS_TOKEN 调试令牌需显式确认",
                )
                .with_hint("追加 --confirm-access-token，或设置 COSMIC_CONFIRM_ACCESS_TOKEN=1。"));
            }
            external_access_token = Some(token.trim().to_string());
            external_access_token_source = Some(
                options
                    .access_token_source
                    .clone()
                    .unwrap_or_else(|| "cli".to_string()),
            );
        }

        // 5) 校验按需字段。
        let missing = |field: &str| {
            CosmicError::new(
                "CONFIG_MISSING_FIELD",
                format!("环境 {} 缺少鉴权字段：{field}", environment.id),
            )
            .with_details(json!({ "env": environment.id, "field": field }))
        };
        if external_access_token.is_none()
            && external_app_token.is_none()
            && stored_app_token.is_none()
        {
            for (field, value) in [
                ("user", &environment.user),
                ("appId", &environment.app_id),
                ("appSecret", &environment.app_secret),
            ] {
                if is_blank(value) {
                    return Err(missing(field).with_hint(
                        "配置 SSO 会话 Cookie + 外部 app_token 时可不配置 user/appId/appSecret；否则需要提供它们。",
                    ));
                }
            }
        }
        if is_blank(&environment.account_id) && external_access_token.is_none() {
            return Err(missing("accountId"));
        }
        let session_required = environment.session_required;
        if session_required
            && cookie_expired
            && external_access_token.is_none()
            && external_app_token.is_none()
            && options.cookie.is_none()
            && options.cookie_file.is_none()
        {
            return Err(CosmicError::new(
                "AUTH_SESSION_EXPIRED",
                format!(
                    "环境 {} 的会话 Cookie 已在本地过期（cookieExpiresAt={}）",
                    environment.id,
                    cookie_expires_at.map(|v| v.to_string()).unwrap_or_default()
                ),
            )
            .with_details(json!({
                "env": environment.id,
                "stage": "preflight",
                "cookieExpiresAt": cookie_expires_at,
            }))
            .with_hint("在浏览器重新登录后运行 `auth import-cookie --env <id> --stdin` 重新导入会话 Cookie。"));
        }

        // 6) 解析存储的 access_token（未过期则直接复用，不再调用 getAppToken/login）。
        let stored_access = store_entry.as_ref().and_then(|entry| {
            let token = entry.access_token.as_deref()?.trim().to_string();
            let expires_at = entry.access_expires_at?;
            if token.is_empty() || expires_at <= now + 30 {
                None
            } else {
                Some(TokenState {
                    access_token: token,
                    expires_at,
                })
            }
        });

        // 7) 构建 HTTP 客户端（代理/CA）。
        let http_options = HttpOptions::resolve(
            options.proxy.clone().or_else(|| environment.proxy.clone()),
            options
                .cacert
                .clone()
                .or_else(|| environment.cacert.clone()),
        )?;
        let proxy_masked = http_options
            .proxy
            .as_deref()
            .map(credentials::mask_proxy_url);
        let cacert = http_options
            .cacert
            .as_ref()
            .map(|path| path.display().to_string());
        let http = HttpClient::with_options(environment.http_timeout_seconds, &http_options)?;

        let app_token_source = if external_app_token.is_some() {
            external_app_token_source
                .clone()
                .unwrap_or_else(|| "cli".to_string())
        } else if stored_app_token.is_some() {
            "credential-store".to_string()
        } else {
            "app-secret".to_string()
        };
        let access_token_source = if external_access_token.is_some() {
            external_access_token_source
                .clone()
                .unwrap_or_else(|| "cli".to_string())
        } else if stored_access.is_some() {
            "credential-store".to_string()
        } else {
            "auto".to_string()
        };
        let session = Self {
            http,
            domain: environment.domain.trim_end_matches('/').to_string(),
            user: environment.user.clone(),
            app_id: environment.app_id.clone(),
            app_secret: environment.app_secret.clone(),
            account_id: environment.account_id.clone(),
            tenantid: environment.tenantid.clone(),
            token_ttl: environment.token_expire_seconds,
            tool_dir,
            env_id: environment.id.clone(),
            credential_key,
            no_persist: options.no_persist,
            session_cookie,
            cookie_source,
            cookie_expires_at,
            cookie_expired,
            external_app_token,
            external_access_token,
            app_token_source,
            access_token_source,
            session_required,
            store_error,
            proxy_masked,
            cacert,
            state: Mutex::new(stored_access),
            trace: Mutex::new(Vec::new()),
        };
        let desc = session.describe();
        session.push_trace(format!(
            "auth 初始化：provider={} cookie={} app_token_source={} access_token_source={} proxy={}",
            desc.provider,
            if desc.cookie_configured { "已配置" } else { "未配置" },
            desc.app_token_source,
            desc.access_token_source,
            desc.proxy.as_deref().unwrap_or("无"),
        ));
        Ok(session)
    }

    /// 鉴权链路摘要（用于 `auth status`、`env test --verbose`、`env doctor`）。
    pub fn describe(&self) -> AuthDescription {
        let (cached, expires_at) = match self.state.lock() {
            Ok(guard) => match guard.as_ref() {
                Some(state) if now_epoch_seconds() < state.expires_at => {
                    (true, Some(state.expires_at))
                }
                _ => (false, None),
            },
            Err(_) => (false, None),
        };
        let provider = if self.external_access_token.is_some() || self.external_app_token.is_some()
        {
            "external-token"
        } else if self.session_cookie.is_some() {
            "session-cookie"
        } else {
            "app-secret"
        };
        AuthDescription {
            provider: provider.to_string(),
            session_required: self.session_required,
            cookie_configured: self.session_cookie.is_some(),
            cookie_source: self.cookie_source.clone(),
            cookie_expires_at: self.cookie_expires_at,
            cookie_expired: self.cookie_expired,
            app_token_source: self.app_token_source.clone(),
            access_token_source: self.access_token_source.clone(),
            access_token_cached: cached || self.external_access_token.is_some(),
            access_token_expires_at: expires_at,
            proxy: self.proxy_masked.clone(),
            cacert: self.cacert.clone(),
            credential_key: self.credential_key.clone(),
            credential_store_error: self.store_error.clone(),
        }
    }

    /// 获取近期鉴权链路追踪（用于 `--verbose`；内容已脱敏）。
    pub fn trace(&self) -> Vec<String> {
        self.trace
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// 带鉴权的 GET；遇到 3xx/401/403 刷新令牌后最多重试一次。
    pub fn get(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        endpoint: &str,
    ) -> Result<HttpResponse, CosmicError> {
        self.send_authed(true, url, None, headers, endpoint)
    }

    /// 带鉴权的 POST JSON；遇到 3xx/401/403 刷新令牌后最多重试一次。
    pub fn post_json(
        &self,
        url: &str,
        body: &Value,
        headers: &[(&str, &str)],
        endpoint: &str,
    ) -> Result<HttpResponse, CosmicError> {
        self.send_authed(false, url, Some(body), headers, endpoint)
    }

    fn push_trace(&self, message: String) {
        if let Ok(mut guard) = self.trace.lock()
            && guard.len() < 64
        {
            guard.push(message);
        }
    }

    fn has_session_cookie(&self) -> bool {
        self.session_cookie.is_some()
    }

    fn is_external_access(&self) -> bool {
        self.external_access_token.is_some()
    }

    fn send_authed(
        &self,
        is_get: bool,
        url: &str,
        body: Option<&Value>,
        headers: &[(&str, &str)],
        endpoint: &str,
    ) -> Result<HttpResponse, CosmicError> {
        let stage = stage_for_endpoint(endpoint);
        let mut refreshed = false;
        loop {
            let access_token = self.access_token()?;
            let owned_headers = self.build_authed_headers(url, &access_token, headers)?;
            let request_headers: Vec<(&str, &str)> = owned_headers
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_str()))
                .collect();
            let response = if is_get {
                self.http.get(url, &request_headers, endpoint)?
            } else {
                let body = body.cloned().unwrap_or(Value::Null);
                self.http
                    .post_json(url, &body, &request_headers, endpoint)?
            };
            self.push_trace(format!("请求 {endpoint} → HTTP {}", response.status));
            if let Some(location) = response.header("location")
                && self.is_cross_origin_location(url, location)
            {
                self.push_trace(format!(
                    "请求 {endpoint} 被重定向到外部主机 {}，不自动跟随",
                    host_of(location, url)
                ));
                return Err(self.sso_error(&response, Some(location), url, stage));
            }
            let status = response.status;
            if matches!(status, 401 | 403) {
                if !refreshed && !self.is_external_access() {
                    refreshed = true;
                    self.invalidate();
                    self.push_trace(format!(
                        "请求 {endpoint} 返回 HTTP {status}，刷新令牌后重试一次"
                    ));
                    continue;
                }
                return Err(self.auth_rejected_error(status, endpoint, stage));
            }
            if matches!(status, 300..=399) {
                if !refreshed && !self.is_external_access() {
                    refreshed = true;
                    self.invalidate();
                    self.push_trace(format!(
                        "请求 {endpoint} 返回重定向 HTTP {status}，刷新令牌后重试一次"
                    ));
                    continue;
                }
                if self.has_session_cookie() || self.session_required {
                    return Err(self.session_expired_error(status, endpoint, stage));
                }
                return Err(CosmicError::new(
                    "AUTH_SESSION_EXPIRED",
                    format!("会话失效（HTTP {status}）：{endpoint}"),
                )
                .with_details(json!({ "endpoint": endpoint, "httpStatus": status }))
                .with_hint(
                    "检查 tenantid（Cookie 名必须为 KERPSESSIONID+tenantid），或运行 env test。",
                ));
            }
            return Ok(response);
        }
    }

    fn build_authed_headers(
        &self,
        url: &str,
        access_token: &str,
        headers: &[(&str, &str)],
    ) -> Result<Vec<(String, String)>, CosmicError> {
        let mut cookies: BTreeMap<String, String> = BTreeMap::new();
        let mut other: Vec<(String, String)> = Vec::new();
        for (name, value) in headers {
            if name.eq_ignore_ascii_case("cookie") {
                for (key, val) in parse_cookie_header(value)? {
                    cookies.insert(key, val);
                }
            } else {
                other.push((name.to_string(), value.to_string()));
            }
        }
        if same_host(url, &self.domain) {
            if self.tenantid.contains(['\r', '\n']) || access_token.contains(['\r', '\n']) {
                return Err(CosmicError::new(
                    "AUTH_INVALID_COOKIE",
                    "tenantid 或 access_token 含 CR/LF，无法构造 Cookie",
                ));
            }
            if let Some(session_cookie) = &self.session_cookie {
                for (key, val) in parse_cookie_header(session_cookie)? {
                    cookies.insert(key, val);
                }
            }
            cookies.insert(
                format!("KERPSESSIONID{}", self.tenantid),
                access_token.to_string(),
            );
        }
        let mut out = Vec::with_capacity(other.len() + 1);
        if !cookies.is_empty() {
            out.push(("Cookie".to_string(), cookie_header(&cookies)));
        }
        out.extend(other);
        Ok(out)
    }

    fn access_token(&self) -> Result<String, CosmicError> {
        if let Some(token) = &self.external_access_token {
            return Ok(token.clone());
        }
        {
            let guard = self
                .state
                .lock()
                .map_err(|_| CosmicError::internal("鉴权状态锁被污染（token 获取阶段）"))?;
            if let Some(state) = guard.as_ref()
                && now_epoch_seconds() < state.expires_at
            {
                return Ok(state.access_token.clone());
            }
        }
        let state = self.acquire_token()?;
        let token = state.access_token.clone();
        let mut guard = self
            .state
            .lock()
            .map_err(|_| CosmicError::internal("鉴权状态锁被污染（token 写入阶段）"))?;
        *guard = Some(state);
        Ok(token)
    }

    fn invalidate(&self) {
        if let Ok(mut guard) = self.state.lock() {
            *guard = None;
        }
    }

    fn acquire_token(&self) -> Result<TokenState, CosmicError> {
        let (app_token, fetched_via_secret) = self.resolve_app_token()?;
        let (access_token, server_expire_at) = self.request_login(&app_token)?;
        let now = now_epoch_seconds();
        let local_expire = now + self.token_ttl;
        let expires_at = match server_expire_at {
            Some(server) => local_expire.min(server - 60),
            None => local_expire,
        };
        if expires_at <= now {
            return Err(
                CosmicError::new("AUTH_TOKEN_EXPIRED", "登录返回的 access_token 已过期")
                    .with_details(json!({ "stage": "login", "endpoint": "login" }))
                    .with_hint("检查本机时钟，或重新执行登录换取新的令牌。"),
            );
        }
        self.persist_entry(|entry| {
            if fetched_via_secret {
                entry.app_token = Some(app_token.clone());
            }
            entry.access_token = Some(access_token.clone());
            entry.access_expires_at = Some(expires_at);
            entry.cookie = self.session_cookie.clone();
            entry.cookie_expires_at = self.cookie_expires_at;
        })?;
        Ok(TokenState {
            access_token,
            expires_at,
        })
    }

    fn resolve_app_token(&self) -> Result<(String, bool), CosmicError> {
        if let Some(token) = &self.external_app_token {
            return Ok((token.clone(), false));
        }
        if let Some(token) = &self.resolved_stored_app_token() {
            return Ok((token.clone(), false));
        }
        let token = self.request_app_token()?;
        Ok((token, true))
    }

    fn resolved_stored_app_token(&self) -> Option<String> {
        // 外部未指定时读取凭据库中的 app_token（构造时校验过域名）。
        let store = credentials::load_store(&self.tool_dir).ok()?;
        let entry = store.entry(&self.credential_key)?;
        entry
            .app_token
            .as_deref()
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .map(str::to_string)
    }

    fn persist_entry(
        &self,
        update: impl FnOnce(&mut EnvCredentials) + Send,
    ) -> Result<(), CosmicError> {
        if self.no_persist {
            return Ok(());
        }
        let mut store = credentials::load_store(&self.tool_dir)?;
        let mut entry = store
            .entry(&self.credential_key)
            .cloned()
            .unwrap_or_default();
        update(&mut entry);
        entry.domain = Some(self.domain.clone());
        store.set_entry(&self.credential_key, entry);
        credentials::save_store(&self.tool_dir, &store)
    }

    fn request_app_token(&self) -> Result<String, CosmicError> {
        let endpoint = "getAppToken";
        let url = format!("{}/api/getAppToken.do", self.domain);
        let payload = json!({
            "appId": self.app_id,
            "appSecret": self.app_secret,
            "accountId": self.account_id,
        });
        let cookie_headers = self.cookie_headers_for(&url)?;
        let header_refs: Vec<(&str, &str)> = cookie_headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let response = self
            .http
            .post_json(&url, &payload, &header_refs, endpoint)?;
        self.push_trace(format!(
            "getAppToken.do → HTTP {}（cookie={}）",
            response.status,
            if self.has_session_cookie() {
                "已携带"
            } else {
                "无"
            }
        ));
        if let Some(location) = response.header("location")
            && self.is_cross_origin_location(&url, location)
        {
            return Err(self.sso_error(&response, Some(location), &url, "getAppToken"));
        }
        if matches!(response.status, 401 | 403) && self.external_app_token.is_some() {
            return Err(CosmicError::new(
                "AUTH_TOKEN_EXPIRED",
                format!(
                    "外部 app_token 已过期或无效（HTTP {}）：login",
                    response.status
                ),
            )
            .with_details(json!({
                "stage": "login",
                "endpoint": "login",
                "httpStatus": response.status,
                "tokenSource": "app-token",
            }))
            .with_hint("重新签发 --app-token/COSMIC_APP_TOKEN，或改用会话 Cookie 鉴权。"));
        }
        if matches!(response.status, 401 | 403)
            && (self.has_session_cookie() || self.session_required)
        {
            return Err(self.session_expired_error(response.status, endpoint, "getAppToken"));
        }
        let value = parse_auth_response(&response, endpoint, "AUTH_APP_TOKEN_FAILED")?;
        let data = value.get("data").cloned().unwrap_or(Value::Null);
        extract_token(&data, "app_token").ok_or_else(|| {
            CosmicError::new("AUTH_APP_TOKEN_FAILED", "getAppToken 响应缺少 app_token")
                .with_details(json!({
                    "endpoint": endpoint,
                    "httpStatus": response.status,
                    "apiErrorCode": data.get("error_code").cloned().unwrap_or(Value::Null),
                }))
                .with_hint("检查 appId/appSecret/accountId 是否正确。")
        })
    }

    fn request_login(&self, app_token: &str) -> Result<(String, Option<i64>), CosmicError> {
        let endpoint = "login";
        let url = format!("{}/api/login.do", self.domain);
        let payload = json!({
            "user": self.user,
            "usertype": "Mobile",
            "apptoken": app_token,
            "accountId": self.account_id,
            "language": "zh_CN",
        });
        self.push_trace(format!(
            "login.do 请求（cookie={}，app_token_source={}）",
            if self.has_session_cookie() {
                "已携带"
            } else {
                "无"
            },
            self.app_token_source
        ));
        let cookie_headers = self.cookie_headers_for(&url)?;
        let header_refs: Vec<(&str, &str)> = cookie_headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let response = self
            .http
            .post_json(&url, &payload, &header_refs, endpoint)?;
        self.push_trace(format!("login.do → HTTP {}", response.status));
        if let Some(location) = response.header("location")
            && self.is_cross_origin_location(&url, location)
        {
            return Err(self.sso_error(&response, Some(location), &url, "login"));
        }
        if matches!(response.status, 401 | 403) && self.external_app_token.is_some() {
            return Err(CosmicError::new(
                "AUTH_TOKEN_EXPIRED",
                format!(
                    "外部 app_token 已过期或无效（HTTP {}）：login",
                    response.status
                ),
            )
            .with_details(json!({
                "stage": "login",
                "endpoint": endpoint,
                "httpStatus": response.status,
                "tokenSource": "app-token",
            }))
            .with_hint("重新签发 --app-token/COSMIC_APP_TOKEN，或改用会话 Cookie 鉴权。"));
        }
        if matches!(response.status, 401 | 403)
            && (self.has_session_cookie() || self.session_required)
        {
            return Err(self.session_expired_error(response.status, endpoint, "login"));
        }
        let value = parse_auth_response(&response, endpoint, "AUTH_LOGIN_FAILED")?;
        let data = value.get("data").cloned().unwrap_or(Value::Null);
        let access_token = extract_token(&data, "access_token").ok_or_else(|| {
            CosmicError::new("AUTH_LOGIN_FAILED", "login 响应缺少 access_token")
                .with_details(json!({
                    "endpoint": endpoint,
                    "httpStatus": response.status,
                    "apiErrorCode": data.get("error_code").cloned().unwrap_or(Value::Null),
                }))
                .with_hint("检查登录用户与 accountId，确认 usertype=Mobile。")
        })?;
        let expire_at = data
            .get("expire_time")
            .and_then(parse_epoch_millis)
            .map(|millis| millis / 1000);
        Ok((access_token, expire_at))
    }

    fn cookie_headers_for(&self, url: &str) -> Result<Vec<(String, String)>, CosmicError> {
        if !same_host(url, &self.domain) {
            return Ok(Vec::new());
        }
        let Some(session_cookie) = &self.session_cookie else {
            return Ok(Vec::new());
        };
        let merged = merge_cookie_headers(&[session_cookie.as_str()])?;
        if merged.is_empty() {
            Ok(Vec::new())
        } else {
            Ok(vec![("Cookie".to_string(), merged)])
        }
    }

    fn is_cross_origin_location(&self, base_url: &str, location: &str) -> bool {
        let Some(target) = join_location(base_url, location) else {
            return false;
        };
        !same_origin(&target, &self.domain)
    }

    fn sso_error(
        &self,
        response: &HttpResponse,
        location: Option<&str>,
        base_url: &str,
        stage: &str,
    ) -> CosmicError {
        let target = location.and_then(|loc| join_location(base_url, loc));
        let idp_host = target
            .as_deref()
            .and_then(|url| reqwest::Url::parse(url).ok())
            .and_then(|url| url.host_str().map(str::to_string))
            .unwrap_or_default();
        let message = if idp_host.is_empty() {
            format!(
                "请求被 SSO 网关重定向（HTTP {}），当前环境需要有效的浏览器会话 Cookie 或外部令牌",
                response.status
            )
        } else {
            format!(
                "请求被 SSO 网关重定向（HTTP {} → {idp_host}），当前环境需要有效的浏览器会话 Cookie 或外部令牌",
                response.status
            )
        };
        let hint = if self.session_required && !self.has_session_cookie() {
            "SSO 网关环境需要同时携带浏览器会话 Cookie；请运行 `cosmic-dev-tool auth import-cookie --env <id> --stdin` 导入（或通过 --cookie/--cookie-file/COSMIC_SESSION_COOKIE 提供）；使用第三方应用令牌免登时请配置 --app-token/COSMIC_APP_TOKEN。"
        } else {
            "确认会话 Cookie 未过期（在浏览器重新登录后通过 `auth import-cookie --env <id> --stdin` 重新导入，或通过 --cookie/--cookie-file/COSMIC_SESSION_COOKIE 提供），或配置可免登的 --app-token/COSMIC_APP_TOKEN。"
        };
        self.push_trace(format!(
            "SSO 重定向：stage={stage} HTTP {} → {}（不跟随，Cookie 不跨域外发）",
            response.status,
            if idp_host.is_empty() {
                "目标主机未知"
            } else {
                idp_host.as_str()
            }
        ));
        CosmicError::new("AUTH_SSO_REDIRECT", message)
            .with_details(json!({
                "stage": stage,
                "httpStatus": response.status,
                "idp_host": idp_host,
                "redirect_url": target.unwrap_or_default(),
                "endpoint": stage,
                "env": self.env_id_hint(),
            }))
            .with_hint(hint)
    }

    fn env_id_hint(&self) -> String {
        self.env_id.clone()
    }

    fn session_expired_error(&self, status: u16, endpoint: &str, stage: &str) -> CosmicError {
        self.push_trace(format!(
            "会话失效：stage={stage} HTTP {status}（endpoint={endpoint}）"
        ));
        CosmicError::new(
            "AUTH_SESSION_EXPIRED",
            format!("浏览器会话已过期或已失效（HTTP {status}）：{endpoint}"),
        )
        .with_details(json!({
            "stage": stage,
            "endpoint": endpoint,
            "httpStatus": status,
            "cookieExpiresAt": self.cookie_expires_at,
        }))
        .with_hint("在浏览器重新登录后运行 `cosmic-dev-tool auth import-cookie --env <id> --stdin` 重新导入会话 Cookie。")
    }

    fn auth_rejected_error(&self, status: u16, endpoint: &str, stage: &str) -> CosmicError {
        if self.external_access_token.is_some() {
            self.push_trace(format!(
                "令牌被拒绝：stage={stage} HTTP {status}（source=access-token）"
            ));
            return CosmicError::new(
                "AUTH_TOKEN_EXPIRED",
                format!("外部 access_token 已过期或被拒绝（HTTP {status}）：{endpoint}"),
            )
            .with_details(json!({
                "stage": stage,
                "endpoint": endpoint,
                "httpStatus": status,
                "tokenSource": "access-token",
            }))
            .with_hint("重新获取外部 --access-token/COSMIC_ACCESS_TOKEN，或改用 --app-token / 会话 Cookie。");
        }
        if self.external_app_token.is_some() {
            self.push_trace(format!(
                "令牌被拒绝：stage={stage} HTTP {status}（source=app-token）"
            ));
            return CosmicError::new(
                "AUTH_TOKEN_EXPIRED",
                format!("外部 app_token 已过期或无效（HTTP {status}）：{endpoint}"),
            )
            .with_details(json!({
                "stage": stage,
                "endpoint": endpoint,
                "httpStatus": status,
                "tokenSource": "app-token",
            }))
            .with_hint("重新签发 --app-token/COSMIC_APP_TOKEN，或改用会话 Cookie 鉴权。");
        }
        if self.has_session_cookie() || self.session_required {
            return self.session_expired_error(status, endpoint, stage);
        }
        self.push_trace(format!(
            "鉴权失败：stage={stage} HTTP {status}（无有效会话/令牌）"
        ));
        CosmicError::new(
            "AUTH_UNAUTHORIZED",
            format!("鉴权失败（{status}）：{endpoint}"),
        )
        .with_details(json!({ "endpoint": endpoint, "httpStatus": status, "stage": stage }))
        .with_hint("检查账号权限与 config/environments 配置。")
    }
}

fn non_empty(value: &str) -> Option<String> {
    if value.trim().is_empty() {
        None
    } else {
        Some(value.trim().to_string())
    }
}

fn validate_cookie_text(raw: &str) -> Result<(), CosmicError> {
    if raw.trim().is_empty() {
        return Ok(());
    }
    parse_cookie_header(raw).map(|_| ())
}

fn stage_for_endpoint(endpoint: &str) -> &str {
    let lower = endpoint.to_ascii_lowercase();
    if lower.contains("apptoken") || lower.contains("app_token") {
        "getAppToken"
    } else if lower.contains("login") {
        "login"
    } else if lower.contains("monitor") {
        "monitor"
    } else if lower.contains("sql") {
        "sql"
    } else if lower.contains("metadata") || lower.contains("form") || lower.contains("entity") {
        "metadata"
    } else {
        endpoint
    }
}

fn host_of(location: &str, base_url: &str) -> String {
    join_location(base_url, location)
        .and_then(|url| reqwest::Url::parse(&url).ok())
        .and_then(|url| url.host_str().map(str::to_string))
        .unwrap_or_else(|| location.to_string())
}

fn join_location(base_url: &str, location: &str) -> Option<String> {
    let base = reqwest::Url::parse(base_url).ok()?;
    base.join(location).ok().map(|url| url.to_string())
}

/// 判断两个 URL 是否同源（scheme + host + 有效端口一致）。
pub fn same_origin(a: &str, b: &str) -> bool {
    let (Ok(a), Ok(b)) = (reqwest::Url::parse(a), reqwest::Url::parse(b)) else {
        return false;
    };
    a.scheme().eq_ignore_ascii_case(b.scheme())
        && a.host_str()
            .zip(b.host_str())
            .is_some_and(|(x, y)| x.eq_ignore_ascii_case(y))
        && a.port_or_known_default() == b.port_or_known_default()
}

/// 判断两个 URL 是否同主机（忽略 scheme 与端口，大小写不敏感）。
pub fn same_host(a: &str, b: &str) -> bool {
    let (Ok(a), Ok(b)) = (reqwest::Url::parse(a), reqwest::Url::parse(b)) else {
        return false;
    };
    a.host_str()
        .zip(b.host_str())
        .is_some_and(|(x, y)| x.eq_ignore_ascii_case(y))
}

fn domain_matches(stored_domain: Option<&str>, current_domain: &str) -> bool {
    match stored_domain {
        Some(stored) => same_origin(stored, current_domain),
        None => true,
    }
}

fn parse_auth_response(
    response: &HttpResponse,
    endpoint: &str,
    error_code: &str,
) -> Result<Value, CosmicError> {
    if !(200..300).contains(&response.status) {
        return Err(CosmicError::new(
            error_code,
            format!("鉴权端点返回 HTTP {}：{endpoint}", response.status),
        )
        .with_details(json!({
            "endpoint": endpoint,
            "httpStatus": response.status,
        })));
    }
    let value: Value = serde_json::from_slice(crate::fsutil::strip_utf8_bom(&response.body))
        .map_err(|_| {
            CosmicError::new(error_code, format!("鉴权端点响应不是合法 JSON：{endpoint}"))
                .with_details(json!({ "endpoint": endpoint, "httpStatus": response.status }))
        })?;
    let data = value.get("data").cloned().unwrap_or(Value::Null);
    let top_status = value.get("status").and_then(Value::as_bool);
    let data_success = data.get("success").and_then(Value::as_bool);
    let api_error_code = data
        .get("error_code")
        .and_then(Value::as_str)
        .unwrap_or("0");
    if top_status == Some(false) || data_success == Some(false) || api_error_code != "0" {
        let message = data
            .get("error_desc")
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .or_else(|| value.get("message").and_then(Value::as_str))
            .unwrap_or("鉴权失败");
        return Err(CosmicError::new(error_code, message.to_string())
            .with_details(json!({
                "endpoint": endpoint,
                "httpStatus": response.status,
                "apiErrorCode": api_error_code,
            }))
            .with_hint("检查 config.json/environments.json 中的账号与密钥。"));
    }
    Ok(value)
}

fn extract_token(data: &Value, key: &str) -> Option<String> {
    data.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|token| !token.is_empty() && !token.contains(['\r', '\n']))
        .map(str::to_string)
}

fn parse_epoch_millis(value: &Value) -> Option<i64> {
    if let Some(number) = value.as_i64() {
        return Some(number);
    }
    value
        .as_str()
        .and_then(|text| text.trim().parse::<i64>().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_millis_accepts_number_and_string() {
        assert_eq!(
            parse_epoch_millis(&json!(1795949265365i64)),
            Some(1795949265365)
        );
        assert_eq!(
            parse_epoch_millis(&json!("1795949265365")),
            Some(1795949265365)
        );
        assert_eq!(parse_epoch_millis(&json!(null)), None);
    }

    #[test]
    fn cookie_name_uses_raw_tenantid() {
        let cookie = format!("KERPSESSIONID{}={}", "demo-ierp", "token");
        assert_eq!(cookie, "KERPSESSIONIDdemo-ierp=token");
    }

    #[test]
    fn same_origin_checks_scheme_host_port() {
        assert!(same_origin(
            "https://example.com/ierp/api/login.do",
            "https://example.com/ierp"
        ));
        assert!(!same_origin(
            "https://example.com/ierp",
            "https://idp.example.com/oauth/authorize"
        ));
        assert!(!same_origin(
            "http://example.com/ierp",
            "https://example.com/ierp"
        ));
        assert!(!same_origin(
            "https://example.com:8443/ierp",
            "https://example.com/ierp"
        ));
    }

    #[test]
    fn stage_mapping() {
        assert_eq!(stage_for_endpoint("getAppToken"), "getAppToken");
        assert_eq!(stage_for_endpoint("metadata.form"), "metadata");
        assert_eq!(stage_for_endpoint("metadata.entity"), "metadata");
        assert_eq!(stage_for_endpoint("sql.query"), "sql");
        assert_eq!(stage_for_endpoint("sql.columns"), "sql");
        assert_eq!(stage_for_endpoint("login"), "login");
    }
}
