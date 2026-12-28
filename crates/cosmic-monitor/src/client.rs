//! Monitor Eye 认证、会话复用与日志查询。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, Duration, NaiveDateTime, Utc};
use cosmic_common::error::CosmicError;
use cosmic_common::http::{HttpClient, HttpOptions, HttpResponse};
use cosmic_common::paths;
use cosmic_common::utils::{self, is_valid_env_id};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::crypto;
use crate::session::{
    self, MonitorSession, SessionLoad, SessionLock, apply_set_cookie_headers, cookie_header,
};

/// 既有 CLI 约定的本地时间偏移（UTC+8）。
pub const DEFAULT_LOCAL_UTC_OFFSET_HOURS: i64 = 8;
/// 默认最大记录数。
pub const DEFAULT_QUERY_SIZE: usize = 5000;
/// 默认查询小时数。
pub const DEFAULT_QUERY_HOURS: f64 = 1.0;

/// 登录选项（不实现 `Debug`，避免验证码文本被打印）。
#[derive(Clone, Default)]
pub struct LoginOptions {
    /// 忽略缓存并强制重新登录。
    pub force_relogin: bool,
    /// 人工验证码文本。
    pub captcha: Option<String>,
    /// 验证码对应的 loginId（覆盖服务端返回）。
    pub login_id: Option<String>,
    /// 验证码图片保存路径。
    pub captcha_image: Option<PathBuf>,
}

/// 登录结果。
pub struct LoginOutcome {
    /// 已建立的会话。
    pub session: MonitorSession,
    /// 是否复用缓存会话。
    pub reused: bool,
    /// 本次会话是否成功写入缓存。
    pub cached: bool,
}

/// 会话状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionStatus {
    /// 存在当前环境/账号的未过期缓存。
    pub cached: bool,
    /// 缓存存在但已超过 TTL。
    pub expired: bool,
    /// 服务端校验通过。
    pub valid: bool,
}

/// 日志查询参数。
#[derive(Clone)]
pub struct LogQueryParams {
    /// TraceId。
    pub trace_id: Option<String>,
    /// 关键字。
    pub keyword: Option<String>,
    /// 开始时间（本地时间，格式 `YYYY-MM-DD HH:MM:SS`）。
    pub start_time: Option<String>,
    /// 未指定开始时间时的最近小时数，支持小数。
    pub hours: f64,
    /// 最大记录数。
    pub size: usize,
}

impl Default for LogQueryParams {
    fn default() -> Self {
        Self {
            trace_id: None,
            keyword: None,
            start_time: None,
            hours: DEFAULT_QUERY_HOURS,
            size: DEFAULT_QUERY_SIZE,
        }
    }
}

/// 日志查询结果。
pub struct QueryOutcome {
    /// 最终记录（含关键字本地过滤结果）。
    pub records: Vec<Value>,
    /// 服务端未过滤记录数。
    pub server_record_count: usize,
    /// 是否触发关键字回退。
    pub keyword_fallback: bool,
    /// 是否发生会话失效后的重新登录。
    pub relogged: bool,
    /// 查询窗口开始时间（UTC ISO）。
    pub start_iso: String,
    /// 查询窗口结束时间（UTC ISO）。
    pub end_iso: String,
}

/// Monitor Eye 客户端（不实现 `Debug`，避免凭据被打印）。
pub struct MonitorClient {
    base_url: String,
    env_id: String,
    username: String,
    password: String,
    tool_dir: PathBuf,
    http: HttpClient,
    external_session: Option<MonitorSession>,
}

impl MonitorClient {
    /// 创建客户端并校验必要参数。
    pub fn new(
        base_url: &str,
        env_id: &str,
        username: &str,
        password: &str,
        tool_dir: PathBuf,
        timeout_seconds: u64,
    ) -> Result<Self, CosmicError> {
        let http_options = HttpOptions::resolve(None, None)?;
        Self::with_options(
            base_url,
            env_id,
            username,
            password,
            tool_dir,
            timeout_seconds,
            &http_options,
            None,
            None,
        )
    }

    /// 创建客户端，支持代理/CA 与外部 Monitor 会话（SSO 网关场景）。
    #[allow(clippy::too_many_arguments)]
    pub fn with_options(
        base_url: &str,
        env_id: &str,
        username: &str,
        password: &str,
        tool_dir: PathBuf,
        timeout_seconds: u64,
        http_options: &HttpOptions,
        external_cookie: Option<&str>,
        external_csrf_token: Option<&str>,
    ) -> Result<Self, CosmicError> {
        if !is_valid_env_id(env_id) {
            return Err(CosmicError::new(
                "INVALID_ARGUMENT",
                format!("环境 id 非法：{env_id}"),
            ));
        }
        let external_cookie = external_cookie
            .map(str::trim)
            .filter(|text| !text.is_empty());
        if external_cookie.is_none() {
            if username.trim().is_empty() {
                return Err(CosmicError::new(
                    "MONITOR_CONFIG_MISSING",
                    format!("环境 {env_id} 缺少 Monitor Eye 用户名（monitor_user）"),
                )
                .with_details(json!({ "env": env_id, "field": "monitor_user" }))
                .with_hint(
                    "在 environments.json 中配置 monitor_user，或使用 env add --monitor-user。",
                ));
            }
            if password.is_empty() {
                return Err(CosmicError::new(
                    "MONITOR_CONFIG_MISSING",
                    format!("环境 {env_id} 缺少 Monitor Eye 密码（monitor_password）"),
                )
                .with_details(json!({ "env": env_id, "field": "monitor_password" }))
                .with_hint(
                    "在 environments.json 中配置 monitor_password，或使用 env add --monitor-password/--monitor-password-stdin。",
                ));
            }
        }
        let base_url = base_url.trim_end_matches('/');
        let parsed = cosmic_common::http::build_url(base_url, "", &[])?;
        let has_host = parsed
            .split_once("://")
            .and_then(|(_, rest)| rest.split('/').next())
            .is_some_and(|host| !host.is_empty());
        if !(parsed.starts_with("http://") || parsed.starts_with("https://")) || !has_host {
            return Err(CosmicError::new(
                "CONFIG_INVALID_DOMAIN",
                format!("环境 {env_id} 的 Monitor Eye 地址必须是 http/https 地址"),
            )
            .with_details(json!({ "env": env_id, "monitorUrl": base_url })));
        }
        let http = HttpClient::with_options(timeout_seconds, http_options)?;
        let effective_username = if username.trim().is_empty() {
            if external_cookie.is_some() {
                "sso".to_string()
            } else {
                String::new()
            }
        } else {
            username.trim().to_string()
        };
        let external_session = match external_cookie {
            Some(cookie) => {
                let cookies = cosmic_common::cookie::parse_cookie_header(cookie)?;
                if cookies.is_empty() {
                    return Err(CosmicError::new(
                        "AUTH_COOKIE_INVALID",
                        "Monitor Eye Cookie 为空或格式非法",
                    ));
                }
                Some(MonitorSession {
                    env_id: env_id.to_string(),
                    base_url: base_url.to_string(),
                    username: effective_username.clone(),
                    cookies,
                    csrf_token: external_csrf_token.map(str::trim).unwrap_or("").to_string(),
                    created_at: Utc::now().timestamp(),
                })
            }
            None => None,
        };
        Ok(Self {
            base_url: base_url.to_string(),
            env_id: env_id.to_string(),
            username: effective_username,
            password: password.to_string(),
            tool_dir,
            http,
            external_session,
        })
    }

    /// Monitor Eye 基础地址。
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// 环境 id。
    pub fn env_id(&self) -> &str {
        &self.env_id
    }

    /// 登录用户名。
    pub fn username(&self) -> &str {
        &self.username
    }

    /// 登录并建立会话；默认先尝试复用缓存。
    pub fn login(&self, options: &LoginOptions) -> Result<LoginOutcome, CosmicError> {
        if let Some(session) = &self.external_session {
            return Ok(LoginOutcome {
                session: session.clone(),
                reused: true,
                cached: false,
            });
        }
        if !options.force_relogin
            && let Some(outcome) = self.try_cached_session()
        {
            return Ok(outcome);
        }
        let _lock = SessionLock::acquire(&self.tool_dir, &self.env_id, &self.username)?;
        if !options.force_relogin
            && let Some(outcome) = self.try_cached_session()
        {
            return Ok(outcome);
        }
        let _ = session::clear_session_cache(&self.tool_dir, &self.env_id, &self.username);
        let session = self.login_once(options)?;
        let cached = session::save_session(&self.tool_dir, &session).is_ok();
        Ok(LoginOutcome {
            session,
            reused: false,
            cached,
        })
    }

    /// 查询当前缓存会话是否有效。
    pub fn status(&self) -> SessionStatus {
        if let Some(session) = &self.external_session {
            return SessionStatus {
                cached: false,
                expired: false,
                valid: self.verify_session(session),
            };
        }
        let now = Utc::now().timestamp();
        match session::load_session(
            &self.tool_dir,
            &self.env_id,
            &self.base_url,
            &self.username,
            now,
        ) {
            SessionLoad::Fresh(session) => {
                let valid = self.verify_session(&session);
                SessionStatus {
                    cached: true,
                    expired: false,
                    valid,
                }
            }
            SessionLoad::Expired => SessionStatus {
                cached: true,
                expired: true,
                valid: false,
            },
            SessionLoad::Mismatch | SessionLoad::Corrupt | SessionLoad::Missing => SessionStatus {
                cached: false,
                expired: false,
                valid: false,
            },
        }
    }

    /// 清除当前环境/账号的会话缓存；返回是否实际删除。
    pub fn logout(&self) -> Result<bool, CosmicError> {
        if self.external_session.is_some() {
            return Ok(false);
        }
        session::clear_session_cache(&self.tool_dir, &self.env_id, &self.username).map_err(|err| {
            let path = session::session_cache_path(&self.tool_dir, &self.env_id, &self.username);
            CosmicError::new(
                "MONITOR_SESSION_IO_FAILED",
                format!("清除 Monitor Eye 会话缓存失败：{err}"),
            )
            .with_details(json!({ "path": path.display().to_string() }))
        })
    }

    /// 查询日志并应用统一的关键字回退规则。
    pub fn query_logs(
        &self,
        session: &mut MonitorSession,
        params: &LogQueryParams,
        login_options: &LoginOptions,
    ) -> Result<QueryOutcome, CosmicError> {
        validate_query_params(params)?;
        let now = Utc::now();
        let (start_iso, end_iso) = resolve_time_window(
            params.start_time.as_deref(),
            params.hours,
            now,
            DEFAULT_LOCAL_UTC_OFFSET_HOURS,
        )?;
        let body = build_query_body(params, &start_iso, &end_iso);
        let mut relogged = false;
        let first_json = self.send_query_with_auth(session, &body, login_options, &mut relogged)?;
        let first_records = extract_records(&first_json)?;
        let first_count = first_records.len();

        let keyword = params.keyword.as_deref().filter(|value| !value.is_empty());
        let (records, server_record_count, keyword_fallback) =
            if first_records.is_empty() && keyword.is_some() {
                let keyword = keyword.unwrap_or_default();
                let mut fallback_params = params.clone();
                fallback_params.keyword = None;
                let fallback_body = build_query_body(&fallback_params, &start_iso, &end_iso);
                let second_json = self
                    .send_query_with_auth(session, &fallback_body, login_options, &mut relogged)
                    .map_err(|err| map_fallback_error(err, keyword))?;
                let all_records = extract_records(&second_json)
                    .map_err(|err| map_fallback_error_with_prefix(err, keyword, "响应格式异常"))?;
                let keyword_lower = keyword.to_lowercase();
                let matched: Vec<Value> = all_records
                    .iter()
                    .filter(|record| record_matches_keyword(record, &keyword_lower))
                    .cloned()
                    .collect();
                let server_count = all_records.len();
                (matched, server_count, true)
            } else {
                (first_records, first_count, false)
            };

        Ok(QueryOutcome {
            records,
            server_record_count,
            keyword_fallback,
            relogged,
            start_iso,
            end_iso,
        })
    }

    fn try_cached_session(&self) -> Option<LoginOutcome> {
        let now = Utc::now().timestamp();
        match session::load_session(
            &self.tool_dir,
            &self.env_id,
            &self.base_url,
            &self.username,
            now,
        ) {
            SessionLoad::Fresh(session) if self.verify_session(&session) => Some(LoginOutcome {
                session,
                reused: true,
                cached: true,
            }),
            _ => None,
        }
    }

    fn verify_session(&self, session: &MonitorSession) -> bool {
        if session.csrf_token.trim().is_empty() && self.external_session.is_none() {
            return false;
        }
        let cookie = session.cookie_header();
        let mut headers: Vec<(&str, &str)> = Vec::new();
        if !session.csrf_token.trim().is_empty() {
            headers.push(("monitor-csrf-token", session.csrf_token.as_str()));
        }
        if !cookie.is_empty() {
            headers.push(("Cookie", cookie.as_str()));
        }
        let body = json!({});
        for (path, endpoint) in [
            ("/user/info", "monitor.userInfo"),
            ("/hasToken", "monitor.hasToken"),
        ] {
            let url = format!("{}{}", self.base_url, path);
            let Ok(response) = self.http.post_json(&url, &body, &headers, endpoint) else {
                continue;
            };
            if matches!(response.status, 200 | 202)
                && let Ok(value) = parse_json_body(&response)
                && business_code(&value) == Some(0)
            {
                return true;
            }
        }
        false
    }

    fn login_once(&self, options: &LoginOptions) -> Result<MonitorSession, CosmicError> {
        let mut cookies: BTreeMap<String, String> = BTreeMap::new();

        let vc_url = format!("{}/verifyCode", self.base_url);
        let vc_response = self.http.post_json(
            &vc_url,
            &json!({ "key": crypto::random_key(16) }),
            &[],
            "monitor.verifyCode",
        )?;
        apply_set_cookie_headers(&mut cookies, &vc_response.headers);
        ensure_login_http_status(&vc_response, "verifyCode")?;
        let vc_json = parse_login_json(&vc_response, "verifyCode")?;
        let vc_object = vc_json.as_object().ok_or_else(|| {
            response_invalid(
                "verifyCode",
                Some(vc_response.status),
                "invalid_root_type",
                None,
            )
        })?;
        let vc_data = vc_object
            .get("data")
            .and_then(Value::as_object)
            .unwrap_or(vc_object);
        let login_id = non_empty_str(vc_data.get("loginId"))
            .or_else(|| non_empty_str(vc_object.get("loginId")))
            .map(str::to_string);
        let Some(login_id) = login_id else {
            let code = business_code(&vc_json);
            let message = body_message(&vc_json);
            if code.is_some_and(|value| value != 0) {
                return Err(login_failed(
                    "verifyCode",
                    &friendly_error_msg(&message),
                    json!({ "apiCode": code, "apiMessage": sanitize_message(&message) }),
                ));
            }
            return Err(response_invalid(
                "verifyCode",
                Some(vc_response.status),
                "missing_login_id",
                Some("检查 domain 是否正确、Monitor Eye 地址是否以 /ierp/monitor/eye 结尾。"),
            ));
        };

        let captcha_enabled = value_as_bool(vc_data.get("enable"));
        let captcha_image_data = non_empty_str(vc_data.get("code")).unwrap_or("");
        let mut captcha_key = String::new();
        let mut effective_login_id = login_id;
        if captcha_enabled && !captcha_image_data.is_empty() {
            let provided_captcha = options
                .captcha
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty());
            let provided_login_id = options
                .login_id
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty());
            if let Some(captcha) = provided_captcha {
                captcha_key = captcha.to_string();
                if let Some(override_id) = provided_login_id {
                    effective_login_id = override_id.to_string();
                }
            } else {
                let image_base64 = captcha_image_data
                    .split_once(',')
                    .map(|(_, value)| value)
                    .unwrap_or(captcha_image_data);
                let image_bytes = STANDARD.decode(image_base64.trim()).map_err(|_| {
                    response_invalid(
                        "captcha",
                        Some(vc_response.status),
                        "invalid_captcha_image",
                        None,
                    )
                })?;
                let image_path = options
                    .captcha_image
                    .clone()
                    .unwrap_or_else(|| paths::monitor_captcha_path(&self.tool_dir, &self.env_id));
                write_captcha_image(&image_path, &image_bytes)?;
                return Err(CosmicError::new(
                    "MONITOR_CAPTCHA_REQUIRED",
                    format!(
                        "Monitor Eye 登录需要验证码。验证码图片已保存：{}（loginId：{effective_login_id}）",
                        image_path.display()
                    ),
                )
                .with_details(json!({
                    "stage": "captcha",
                    "captchaRequired": true,
                    "loginId": effective_login_id,
                    "captchaImage": image_path.display().to_string(),
                    "enable": true,
                }))
                .with_hint(
                    "识别图片后使用 --captcha <验证码> --login-id <loginId> 重新运行同一命令。",
                ));
            }
        }

        let public_key_url = cosmic_common::http::build_url(
            &self.base_url,
            "/getPublicKey",
            &[("userName", &self.username)],
        )?;
        let mut pk_response = self
            .http
            .get(&public_key_url, &[], "monitor.getPublicKey")?;
        apply_set_cookie_headers(&mut cookies, &pk_response.headers);
        if pk_response.status == 200 && !pk_response.text().trim_start().starts_with('{') {
            let fallback_url = format!("{}/getPublicKey", self.base_url);
            pk_response = self.http.post_form(
                &fallback_url,
                &[("userName", &self.username)],
                &[],
                "monitor.getPublicKey",
            )?;
            apply_set_cookie_headers(&mut cookies, &pk_response.headers);
        }
        ensure_login_http_status(&pk_response, "getPublicKey")?;
        let pk_json = parse_login_json(&pk_response, "getPublicKey")?;
        let public_key = non_empty_str(pk_json.get("publicKey"))
            .or_else(|| {
                pk_json
                    .get("data")
                    .and_then(Value::as_object)
                    .and_then(|data| data.get("publicKey"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
            })
            .unwrap_or("");
        if public_key.is_empty() {
            let message = body_message(&pk_json);
            let reason = if message.is_empty() {
                "获取 RSA 公钥失败，用户名可能不存在".to_string()
            } else {
                friendly_error_msg(&message)
            };
            return Err(login_failed(
                "getPublicKey",
                &reason,
                json!({
                    "reason": "public_key_missing",
                    "apiCode": business_code(&pk_json),
                    "apiMessage": sanitize_message(&message),
                }),
            ));
        }

        let encrypted_password =
            crypto::encrypt_password(public_key, &self.password).map_err(|reason| {
                login_failed("encrypt", &reason, json!({ "reason": "encrypt_failed" }))
            })?;

        if captcha_key.is_empty() {
            cookies.remove("verifyCode");
        } else {
            cookies.insert("verifyCode".to_string(), captcha_key);
        }
        let cookie = cookie_header(&cookies);
        let mut headers: Vec<(&str, &str)> = Vec::new();
        if !cookie.is_empty() {
            headers.push(("Cookie", cookie.as_str()));
        }
        let login_body = json!({
            "username": self.username,
            "password": encrypted_password,
            "key": "",
            "loginId": effective_login_id,
        });
        let login_url = format!("{}/login", self.base_url);
        let login_response =
            self.http
                .post_json(&login_url, &login_body, &headers, "monitor.login")?;
        apply_set_cookie_headers(&mut cookies, &login_response.headers);
        let csrf_token = login_response
            .header("monitor-csrf-token")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        ensure_login_http_status(&login_response, "login")?;
        let login_json = parse_login_json(&login_response, "login")?;
        let code = business_code(&login_json);
        if code != Some(0) {
            let message = body_message(&login_json);
            let (reason, details) = if message.is_empty() && code.is_none() {
                (
                    "登录响应缺少 code 字段".to_string(),
                    json!({ "reason": "missing_code" }),
                )
            } else {
                (
                    friendly_error_msg(&message),
                    json!({ "apiCode": code, "apiMessage": sanitize_message(&message) }),
                )
            };
            return Err(login_failed("login", &reason, details));
        }
        let Some(csrf_token) = csrf_token else {
            return Err(login_failed(
                "login",
                "用户名或密码错误（未获取到有效会话）",
                json!({ "reason": "missing_csrf" }),
            ));
        };
        if cookies.is_empty() {
            return Err(login_failed(
                "login",
                "登录响应未返回认证 Cookie",
                json!({ "reason": "missing_cookie" }),
            ));
        }

        Ok(MonitorSession {
            env_id: self.env_id.clone(),
            base_url: self.base_url.clone(),
            username: self.username.clone(),
            cookies,
            csrf_token,
            created_at: Utc::now().timestamp(),
        })
    }

    fn send_query_with_auth(
        &self,
        session: &mut MonitorSession,
        body: &Value,
        login_options: &LoginOptions,
        relogged: &mut bool,
    ) -> Result<Value, CosmicError> {
        loop {
            let response = self.post_query(session, body, "/logQuery")?;
            let (endpoint, response) = if response.status == 404 {
                (
                    "monitor.logQuery.query",
                    self.post_query(session, body, "/logQuery/query")?,
                )
            } else {
                ("monitor.logQuery", response)
            };
            if is_auth_redirect(&response) {
                return Err(monitor_sso_redirect(endpoint, &response));
            }
            if matches!(response.status, 401 | 403) {
                self.relogin_after_expired(session, login_options, relogged)?;
                continue;
            }
            if !(200..300).contains(&response.status) {
                return Err(query_http_error(response.status, endpoint));
            }
            let json = parse_query_json(&response)?;
            if let Some(code) = business_code(&json)
                && code != 0
            {
                let message = body_message(&json);
                if matches!(code, 50009 | 401 | 403 | 301) {
                    self.relogin_after_expired(session, login_options, relogged)?;
                    continue;
                }
                return Err(CosmicError::new(
                    "MONITOR_QUERY_FAILED",
                    format!(
                        "Monitor Eye 日志查询失败（业务码 {code}）：{}",
                        friendly_error_msg(&message)
                    ),
                )
                .with_details(json!({
                    "stage": "query",
                    "apiCode": code,
                    "apiMessage": sanitize_message(&message),
                }))
                .with_hint("检查查询条件或 Monitor Eye 服务状态后重试。"));
            }
            return Ok(json);
        }
    }

    fn post_query(
        &self,
        session: &MonitorSession,
        body: &Value,
        path: &str,
    ) -> Result<HttpResponse, CosmicError> {
        let url = format!("{}{}", self.base_url, path);
        let cookie = session.cookie_header();
        let mut headers: Vec<(&str, &str)> = Vec::new();
        if !session.csrf_token.trim().is_empty() {
            headers.push(("monitor-csrf-token", session.csrf_token.as_str()));
        }
        if !cookie.is_empty() {
            headers.push(("Cookie", cookie.as_str()));
        }
        let endpoint = if path == "/logQuery" {
            "monitor.logQuery"
        } else {
            "monitor.logQuery.query"
        };
        self.http.post_json(&url, body, &headers, endpoint)
    }

    fn relogin_after_expired(
        &self,
        session: &mut MonitorSession,
        login_options: &LoginOptions,
        relogged: &mut bool,
    ) -> Result<(), CosmicError> {
        if self.external_session.is_some() {
            return Err(CosmicError::new(
                "MONITOR_SESSION_EXPIRED",
                "Monitor Eye 外部会话 Cookie 已失效",
            )
            .with_details(json!({ "stage": "query", "reason": "external_session_expired" }))
            .with_hint("重新从浏览器获取 Cookie，并通过 --monitor-cookie/--monitor-csrf-token 或环境变量注入。"));
        }
        if *relogged {
            return Err(CosmicError::new(
                "MONITOR_SESSION_EXPIRED",
                "Monitor Eye 会话失效，重新登录后仍被拒绝",
            )
            .with_details(json!({
                "stage": "query",
                "reason": "session_expired_after_relogin",
            }))
            .with_hint("检查账号权限或稍后重试；必要时使用 --force-relogin 重新登录。"));
        }
        *relogged = true;
        let _ = session::clear_session_cache(&self.tool_dir, &self.env_id, &self.username);
        let mut options = login_options.clone();
        options.force_relogin = false;
        let outcome = self.login(&options)?;
        *session = outcome.session;
        Ok(())
    }
}

/// 校验查询参数，供 CLI 在发起认证前尽早返回参数错误。
pub fn validate_query_params(params: &LogQueryParams) -> Result<(), CosmicError> {
    if params.size == 0 {
        return Err(CosmicError::new("INVALID_ARGUMENT", "--size 必须大于 0")
            .with_details(json!({ "size": params.size })));
    }
    resolve_time_window(
        params.start_time.as_deref(),
        params.hours,
        Utc::now(),
        DEFAULT_LOCAL_UTC_OFFSET_HOURS,
    )?;
    Ok(())
}

/// 解析时间窗口并格式化为 Monitor Eye 要求的 UTC ISO。
pub fn resolve_time_window(
    start_time: Option<&str>,
    hours: f64,
    now: DateTime<Utc>,
    local_utc_offset_hours: i64,
) -> Result<(String, String), CosmicError> {
    if !hours.is_finite() || hours <= 0.0 || hours > 1_000_000.0 {
        return Err(
            CosmicError::new("INVALID_ARGUMENT", "--hours 必须是大于 0 的有限数值")
                .with_details(json!({ "hours": hours })),
        );
    }
    let end_iso = format_utc_iso(now);
    let start_iso = match start_time {
        Some(raw) => {
            let trimmed = raw.trim();
            let naive =
                NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S").map_err(|_| {
                    CosmicError::new(
                        "INVALID_ARGUMENT",
                        format!("--start-time 格式错误：{trimmed}，应为 YYYY-MM-DD HH:MM:SS"),
                    )
                    .with_details(json!({ "startTime": trimmed }))
                    .with_hint("示例：--start-time \"2026-12-24 10:00:00\"（本地时间 UTC+8）。")
                })?;
            let utc = naive - Duration::hours(local_utc_offset_hours);
            format_utc_iso(utc.and_utc())
        }
        None => {
            let millis = (hours * 3_600_000.0).round() as i64;
            let start = now - Duration::milliseconds(millis);
            format_utc_iso(start)
        }
    };
    Ok((start_iso, end_iso))
}

fn format_utc_iso(value: DateTime<Utc>) -> String {
    value.format("%Y-%m-%dT%H:%M:%S.000Z").to_string()
}

/// 构造日志查询请求体，保持字段顺序、空字符串与 `slowQuery: false`。
pub fn build_query_body(params: &LogQueryParams, start_iso: &str, end_iso: &str) -> Value {
    json!({
        "time": [start_iso, end_iso],
        "traceId": params.trace_id.as_deref().unwrap_or(""),
        "size": params.size,
        "keyword": params.keyword.as_deref().unwrap_or(""),
        "appName": "",
        "instanceId": "",
        "tenantId": "",
        "level": "",
        "ip": "",
        "className": "",
        "methodName": "",
        "opKey": "",
        "opMethod": "",
        "appId": "",
        "accountId": "",
        "formId": "",
        "formName": "",
        "userID": "",
        "userName": "",
        "datasource": "",
        "slowQuery": false
    })
}

fn extract_records(value: &Value) -> Result<Vec<Value>, CosmicError> {
    let data = value.get("data");
    match data {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => Ok(items.clone()),
        Some(Value::Object(object)) => {
            let candidate = object.get("records").or_else(|| object.get("data"));
            match candidate {
                Some(Value::Array(items)) => Ok(items.clone()),
                Some(Value::Null) | None => Err(response_invalid(
                    "query",
                    None,
                    "unrecognized_data_shape",
                    Some("响应 data 对象缺少 records 或 data 数组。"),
                )),
                Some(_) => Err(response_invalid(
                    "query",
                    None,
                    "unrecognized_data_shape",
                    Some("响应 data 对象中的 records/data 不是数组。"),
                )),
            }
        }
        Some(_) => Err(response_invalid(
            "query",
            None,
            "unrecognized_data_shape",
            Some("响应 data 既不是数组也不是对象。"),
        )),
    }
}

fn record_matches_keyword(record: &Value, keyword_lower: &str) -> bool {
    serde_json::to_string(record)
        .map(|text| text.to_lowercase().contains(keyword_lower))
        .unwrap_or(false)
}

fn map_fallback_error(err: CosmicError, keyword: &str) -> CosmicError {
    if matches!(
        err.code.as_str(),
        "MONITOR_AUTH_FAILED"
            | "MONITOR_CAPTCHA_REQUIRED"
            | "MONITOR_SESSION_EXPIRED"
            | "MONITOR_LOGIN_IN_PROGRESS"
            | "MONITOR_CONFIG_MISSING"
            | "MONITOR_SSO_REDIRECT"
    ) {
        return err;
    }
    map_fallback_error_with_prefix(err, keyword, "请求失败")
}

fn map_fallback_error_with_prefix(err: CosmicError, keyword: &str, summary: &str) -> CosmicError {
    if matches!(
        err.code.as_str(),
        "MONITOR_AUTH_FAILED"
            | "MONITOR_CAPTCHA_REQUIRED"
            | "MONITOR_SESSION_EXPIRED"
            | "MONITOR_LOGIN_IN_PROGRESS"
            | "MONITOR_CONFIG_MISSING"
            | "MONITOR_SSO_REDIRECT"
    ) {
        return err;
    }
    let mut details = json!({
        "stage": "keywordFallback",
        "keyword": keyword,
        "causeCode": err.code,
        "causeMessage": sanitize_message(&err.message),
    });
    if let Some(cause_details) = err.details
        && let Some(target) = details.as_object_mut()
    {
        target.insert("causeDetails".to_string(), cause_details);
    }
    CosmicError::new(
        "MONITOR_KEYWORD_FALLBACK_FAILED",
        format!("关键字回退查询失败（{summary}）：{}", err.message),
    )
    .with_details(details)
    .with_hint("检查服务端日志查询接口状态，或增大 --hours 后重试。")
}

fn ensure_login_http_status(response: &HttpResponse, stage: &str) -> Result<(), CosmicError> {
    if (200..300).contains(&response.status) {
        return Ok(());
    }
    if response.status == 429 || (500..600).contains(&response.status) {
        let mut error =
            CosmicError::from_http_status(response.status, &format!("monitor.{stage}"), "");
        if let Some(details) = error.details.as_mut().and_then(Value::as_object_mut) {
            details.insert("stage".to_string(), Value::String(stage.to_string()));
        }
        return Err(error);
    }
    if (300..400).contains(&response.status) {
        return Err(monitor_sso_redirect(&format!("monitor.{stage}"), response));
    }
    // 4xx 允许后续按 JSON 业务错误解析；非 JSON 会在 parse_login_json 中报响应错误。
    Ok(())
}

fn parse_login_json(response: &HttpResponse, stage: &str) -> Result<Value, CosmicError> {
    parse_json_body(response).map_err(|_| {
        response_invalid(
            stage,
            Some(response.status),
            "non_json",
            Some("检查 domain 是否正确、Monitor Eye 地址是否以 /ierp/monitor/eye 结尾。"),
        )
    })
}

fn parse_query_json(response: &HttpResponse) -> Result<Value, CosmicError> {
    parse_json_body(response).map_err(|_| {
        response_invalid(
            "query",
            Some(response.status),
            "non_json",
            Some("检查 Monitor Eye 服务端版本与日志查询接口兼容性。"),
        )
    })
}

fn parse_json_body(response: &HttpResponse) -> Result<Value, CosmicError> {
    serde_json::from_slice::<Value>(cosmic_common::fsutil::strip_utf8_bom(&response.body))
        .map_err(|_| CosmicError::internal("invalid json"))
}

fn business_code(value: &Value) -> Option<i64> {
    match value.get("code") {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|float| float as i64)),
        Some(Value::String(text)) => text.trim().parse::<i64>().ok().or(Some(-1)),
        Some(_) => Some(-1),
    }
}

fn body_message(value: &Value) -> String {
    value
        .get("msg")
        .and_then(Value::as_str)
        .or_else(|| value.get("message").and_then(Value::as_str))
        .unwrap_or("")
        .to_string()
}

fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn value_as_bool(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => matches!(
            text.trim().to_ascii_lowercase().as_str(),
            "true" | "1" | "yes"
        ),
        Some(Value::Number(number)) => number.as_i64().is_some_and(|value| value != 0),
        _ => false,
    }
}

fn is_auth_redirect(response: &HttpResponse) -> bool {
    (300..400).contains(&response.status)
}

fn monitor_sso_redirect(stage: &str, response: &HttpResponse) -> CosmicError {
    let mut details = json!({
        "stage": stage,
        "httpStatus": response.status,
        "reason": "sso_redirect",
    });
    if let Some(location) = response.header("location") {
        let sanitized: String = location
            .split(['?', '#'])
            .next()
            .unwrap_or(location)
            .chars()
            .take(200)
            .collect();
        let authority = location
            .split_once("://")
            .map(|(_, rest)| rest)
            .unwrap_or(location)
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("");
        let host = authority
            .rsplit('@')
            .next()
            .unwrap_or(authority)
            .split(':')
            .next()
            .unwrap_or("");
        details["idp_host"] = json!(host);
        details["redirect_url"] = json!(sanitized);
        details["location"] = json!(sanitized);
    }
    CosmicError::new(
        "MONITOR_SSO_REDIRECT",
        format!(
            "Monitor Eye 请求被重定向到统一登录页（HTTP {}）：Monitor Eye 与苍穹通常共享 SSO 网关会话，需要同时提供有效的苍穹会话 Cookie 与 Monitor Eye 会话 Cookie",
            response.status
        ),
    )
    .with_details(details)
    .with_hint(
        "在浏览器完成 SSO 登录后，分别用 --cookie/--cookie-file/COSMIC_SESSION_COOKIE 提供苍穹会话 Cookie，用 --monitor-cookie/--monitor-csrf-token 或环境变量 COSMIC_MONITOR_COOKIE / COSMIC_MONITOR_CSRF_TOKEN 提供 Monitor Eye 会话。",
    )
}

fn login_failed(stage: &str, reason: &str, details: Value) -> CosmicError {
    let mut object = match details {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    object.insert("stage".to_string(), Value::String(stage.to_string()));
    let hint = if reason.contains("验证码") {
        "若验证码错误或过期，请重新运行不带 --captcha 的命令获取新验证码，再使用 --captcha/--login-id 登录。"
    } else {
        "检查 environments.json 中该环境的 monitor_user/monitor_password 与 Monitor Eye 服务状态。"
    };
    CosmicError::new(
        "MONITOR_AUTH_FAILED",
        format!("Monitor Eye 登录失败：{reason}"),
    )
    .with_details(Value::Object(object))
    .with_hint(hint)
}

fn response_invalid(
    stage: &str,
    http_status: Option<u16>,
    reason: &str,
    hint: Option<&str>,
) -> CosmicError {
    let mut details = json!({ "stage": stage, "reason": reason });
    if let Some(status) = http_status
        && let Some(object) = details.as_object_mut()
    {
        object.insert("httpStatus".to_string(), json!(status));
    }
    let error = CosmicError::new(
        "MONITOR_RESPONSE_INVALID",
        format!("Monitor Eye {stage} 响应格式不符合预期（{reason}）"),
    )
    .with_details(details);
    match hint {
        Some(hint) => error.with_hint(hint),
        None => error,
    }
}

fn query_http_error(status: u16, endpoint: &str) -> CosmicError {
    let retryable = status == 429 || (500..600).contains(&status);
    let hint = if status == 404 {
        "确认 Monitor Eye 地址正确且服务端支持 /logQuery 或 /logQuery/query。"
    } else if retryable {
        "稍后重试。"
    } else {
        "检查服务状态与账号权限。"
    };
    CosmicError::new(
        "MONITOR_QUERY_FAILED",
        format!("Monitor Eye 日志查询失败（HTTP {status}）"),
    )
    .with_details(json!({
        "stage": "query",
        "httpStatus": status,
        "endpoint": endpoint,
        "retryable": retryable,
    }))
    .with_hint(hint)
}

fn sanitize_message(message: &str) -> String {
    let truncated: String = message.chars().take(300).collect();
    utils::redact_sensitive(&truncated)
}

fn write_captcha_image(path: &Path, bytes: &[u8]) -> Result<(), CosmicError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            CosmicError::new(
                "OUTPUT_WRITE_FAILED",
                format!("无法创建验证码图片目录 {}：{err}", parent.display()),
            )
            .with_details(json!({ "path": parent.display().to_string() }))
            .with_hint("检查 --captcha-image 路径是否可写。")
        })?;
    }
    fs::write(path, bytes).map_err(|err| {
        CosmicError::new(
            "OUTPUT_WRITE_FAILED",
            format!("无法保存验证码图片 {}：{err}", path.display()),
        )
        .with_details(json!({ "path": path.display().to_string() }))
        .with_hint("检查 --captcha-image 路径是否可写。")
    })
}

static PASSWORD_INCORRECT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)user does not exist or password is incorrect").expect("valid regex")
});
static USER_NOT_EXIST_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)user.*not.*exist").expect("valid regex"));
static PASSWORD_ERROR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)password.*incorrect|invalid.*password").expect("valid regex")
});
static ACCOUNT_LOCKED_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)account.*locked").expect("valid regex"));
static LOCKED_MINUTES_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(\d+)\s*minutes").expect("valid regex"));
static UNAUTHORIZED_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)unauthorized|authentication failed").expect("valid regex"));
static DNS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)Name or service not known|ENOTFOUND|nodename nor servname")
        .expect("valid regex")
});
static CONNECTION_REFUSED_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)Connection refused|ECONNREFUSED").expect("valid regex"));
static TIMEOUT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)timed?\s*out|ETIMEDOUT|ConnectTimeout").expect("valid regex")
});
static MAX_RETRIES_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)Max retries exceeded|NewConnectionError").expect("valid regex")
});

/// 将服务端错误消息转换为用户友好的中文说明。
pub fn friendly_error_msg(message: &str) -> String {
    if message.trim().is_empty() {
        return "未知错误".to_string();
    }
    let text = message.trim();
    if PASSWORD_INCORRECT_RE.is_match(text) {
        return "用户名或密码错误，请检查后重试".to_string();
    }
    if USER_NOT_EXIST_RE.is_match(text) {
        return "用户不存在，请检查用户名".to_string();
    }
    if PASSWORD_ERROR_RE.is_match(text) {
        return "密码错误，请检查密码".to_string();
    }
    if ACCOUNT_LOCKED_RE.is_match(text) {
        let wait = LOCKED_MINUTES_RE
            .captures(text)
            .and_then(|caps| caps.get(1))
            .map(|value| format!("{}分钟后", value.as_str()))
            .unwrap_or_else(|| "稍后".to_string());
        return format!("账号已被锁定（登录错误次数过多），请{wait}再试");
    }
    if UNAUTHORIZED_RE.is_match(text) {
        return "认证失败，请检查用户名和密码".to_string();
    }
    if DNS_RE.is_match(text) {
        return "域名无法解析，请检查服务器地址是否正确".to_string();
    }
    if CONNECTION_REFUSED_RE.is_match(text) {
        return "无法连接服务器（连接被拒绝），请检查服务器地址和端口".to_string();
    }
    if TIMEOUT_RE.is_match(text) {
        return "请求超时，请检查网络连接或服务器状态".to_string();
    }
    if MAX_RETRIES_RE.is_match(text) {
        return "无法连接服务器，请检查服务器地址和网络".to_string();
    }
    if text.contains("404") || text.contains("Not Found") {
        return "接口不存在（HTTP 404），请检查URL是否以 /ierp/monitor/eye 结尾".to_string();
    }
    if text.contains("500") || text.contains("Internal Server Error") {
        return "服务器内部错误（HTTP 500），请稍后重试".to_string();
    }
    text.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .expect("valid timestamp")
            .with_timezone(&Utc)
    }

    #[test]
    fn query_body_keeps_python_field_order_and_empties() {
        let params = LogQueryParams {
            trace_id: Some("bf94dffc1e3146ce".into()),
            keyword: Some("PkUtil".into()),
            start_time: None,
            hours: 24.0,
            size: 5000,
        };
        let body = build_query_body(
            &params,
            "2026-12-23T12:00:00.000Z",
            "2026-12-24T12:00:00.000Z",
        );
        let object = body.as_object().expect("object");
        let keys: Vec<&str> = object.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            vec![
                "time",
                "traceId",
                "size",
                "keyword",
                "appName",
                "instanceId",
                "tenantId",
                "level",
                "ip",
                "className",
                "methodName",
                "opKey",
                "opMethod",
                "appId",
                "accountId",
                "formId",
                "formName",
                "userID",
                "userName",
                "datasource",
                "slowQuery",
            ]
        );
        assert_eq!(
            body["time"],
            json!(["2026-12-23T12:00:00.000Z", "2026-12-24T12:00:00.000Z"])
        );
        assert_eq!(body["traceId"], "bf94dffc1e3146ce");
        assert_eq!(body["size"], 5000);
        assert_eq!(body["keyword"], "PkUtil");
        assert_eq!(body["slowQuery"], false);
        assert_eq!(body["userID"], "");
        assert_eq!(
            build_query_body(&LogQueryParams::default(), "s", "e")["traceId"],
            ""
        );
    }

    #[test]
    fn time_window_converts_local_time_from_utc8() {
        let now = utc("2026-12-24T12:30:45.789Z");
        let (start, end) =
            resolve_time_window(Some("2026-12-24 10:00:00"), 1.0, now, 8).expect("window");
        assert_eq!(start, "2026-12-24T02:00:00.000Z");
        assert_eq!(end, "2026-12-24T12:30:45.000Z");

        let (start, end) = resolve_time_window(None, 1.5, now, 8).expect("window");
        assert_eq!(start, "2026-12-24T11:00:45.000Z");
        assert_eq!(end, "2026-12-24T12:30:45.000Z");
    }

    #[test]
    fn invalid_time_arguments_are_rejected() {
        let now = utc("2026-12-24T12:30:45.789Z");
        let err = resolve_time_window(Some("2026/12/24 10:00:00"), 1.0, now, 8)
            .expect_err("invalid start time");
        assert_eq!(err.code, "INVALID_ARGUMENT");
        assert_eq!(err.exit_code, 2);
        for hours in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let err = resolve_time_window(None, hours, now, 8).expect_err("invalid hours");
            assert_eq!(err.code, "INVALID_ARGUMENT");
        }
        let err = resolve_time_window(Some("   "), 1.0, now, 8).expect_err("blank");
        assert_eq!(err.code, "INVALID_ARGUMENT");
    }

    #[test]
    fn records_extraction_supports_observed_shapes() {
        let records = json!([{"a": 1}]);
        assert_eq!(
            extract_records(&json!({ "code": 0, "data": records })).expect("array"),
            vec![json!({"a": 1})]
        );
        assert_eq!(
            extract_records(&json!({ "data": { "records": records } })).expect("records"),
            vec![json!({"a": 1})]
        );
        assert_eq!(
            extract_records(&json!({ "data": { "data": records } })).expect("nested"),
            vec![json!({"a": 1})]
        );
        assert!(
            extract_records(&json!({ "code": 0 }))
                .expect("missing data")
                .is_empty()
        );
        let err = extract_records(&json!({ "data": "unexpected" })).expect_err("invalid shape");
        assert_eq!(err.code, "MONITOR_RESPONSE_INVALID");
        assert_eq!(err.exit_code, 5);
    }

    #[test]
    fn friendly_errors_cover_known_cases() {
        assert_eq!(
            friendly_error_msg("User does not exist or password is incorrect"),
            "用户名或密码错误，请检查后重试"
        );
        assert_eq!(
            friendly_error_msg("Account is locked, try again in 30 minutes"),
            "账号已被锁定（登录错误次数过多），请30分钟后再试"
        );
        assert_eq!(friendly_error_msg(""), "未知错误");
        assert_eq!(friendly_error_msg("其他错误"), "其他错误");
    }

    #[test]
    fn client_validates_required_fields() {
        let dir = tempfile::tempdir().expect("tempdir");
        let err = MonitorClient::new(
            "https://example.com/ierp/monitor/eye",
            "demo_uat",
            "",
            "secret",
            dir.path().to_path_buf(),
            30,
        )
        .err()
        .expect("missing user");
        assert_eq!(err.code, "MONITOR_CONFIG_MISSING");
        assert_eq!(err.exit_code, 3);
        let err = MonitorClient::new(
            "ftp://example.com/ierp/monitor/eye",
            "demo_uat",
            "admin",
            "secret",
            dir.path().to_path_buf(),
            30,
        )
        .err()
        .expect("bad scheme");
        assert_eq!(err.code, "CONFIG_INVALID_DOMAIN");
    }
}
