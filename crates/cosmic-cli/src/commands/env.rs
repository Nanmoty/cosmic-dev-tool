//! 环境命令：init/add/list/show/test 与规划中的 remove/default。

use std::io::Read;
use std::net::ToSocketAddrs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::json;

use cosmic_common::auth::AuthSession;
use cosmic_common::config::{self, ConfigBundle, EffectiveEnvironment, EnvironmentConfig};
use cosmic_common::credentials;
use cosmic_common::error::CosmicError;
use cosmic_common::http::{HttpClient, HttpOptions};
use cosmic_common::paths;
use cosmic_metadata::online::OnlineMetadata;
use cosmic_sql::{CosmicSqlClient, guard_read_only};

use crate::cli::{Cli, EnvAction, EnvAddArgs};
use crate::context::{EnvContext, RunOutput, Runtime, Setup, open_auth, resolve_environment};

/// `env` 命令入口。
pub fn run(runtime: Runtime, cli: &Cli, action: EnvAction) -> Result<RunOutput, CosmicError> {
    match action {
        EnvAction::Init => init(runtime, cli),
        EnvAction::Add(args) => add(runtime, cli, args),
        EnvAction::List => list(runtime, cli),
        EnvAction::Show { id, show_secrets } => show(runtime, cli, &id, show_secrets),
        EnvAction::Test { id } => test(runtime, cli, &id),
        EnvAction::Doctor { id } => doctor(runtime, cli, id.as_deref()),
        EnvAction::Remove { .. } => planned("env remove", "删除环境"),
        EnvAction::Default { .. } => planned("env default", "设置默认环境"),
    }
}

fn planned(command: &str, capability: &str) -> Result<RunOutput, CosmicError> {
    Err(CosmicError::new(
        "COMMAND_NOT_IMPLEMENTED",
        format!("规划能力，当前版本未实现：{command}（{capability}）"),
    )
    .with_hint("当前可通过手工编辑 config.json / environments.json 完成对应操作。"))
}

/// 验证 SQL：`sys` 路由查询预置账号。
const VERIFY_DB_ROUTE: &str = "sys";
/// 验证 SQL 文本。
const VERIFY_SQL: &str = "SELECT fid,fnumber FROM t_sec_user WHERE fid = 1;";
/// 验证元数据表单。
const VERIFY_FORM: &str = "pc_devportal_main";

fn init(runtime: Runtime, cli: &Cli) -> Result<RunOutput, CosmicError> {
    let setup = Setup::load(runtime, cli, false)?;
    let files = paths::resolve_config_files_for_init(cli.config.as_deref())?;
    let created = config::init_config_files(&files)?;
    setup.reporter.debug(
        "env.init",
        &format!(
            "created={}",
            created
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(",")
        ),
    );
    Ok(RunOutput::json(json!({})))
}

fn add(runtime: Runtime, cli: &Cli, args: EnvAddArgs) -> Result<RunOutput, CosmicError> {
    let setup = Setup::load(runtime, cli, true)?;
    let bundle = setup.bundle()?;
    let app_secret = resolve_app_secret(&args)?;
    let monitor_password = resolve_monitor_password(&args)?;
    let environment = EnvironmentConfig {
        id: args.id.clone(),
        name: Some(args.name),
        domain: Some(args.domain),
        sql_api_url: args.sql_api_url,
        user: args.user,
        app_id: args.app_id,
        app_secret,
        tenantid: Some(args.tenantid),
        account_id: Some(args.account_id),
        lib_dir: args.lib_dir,
        monitor_user: args.monitor_user,
        monitor_password,
        session_cookie_ref: args.session_cookie_ref,
        session_required: if args.session_required {
            Some(true)
        } else {
            None
        },
    };
    let mut validation_warnings = Vec::new();
    config::validate_environment(&environment, 0, &mut validation_warnings)?;
    for warning in &validation_warnings {
        setup.reporter.warning(warning);
    }

    let effective = effective_with(bundle, &environment, &setup.runtime.tool_dir)?;
    verify_environment(cli, &effective, &setup.runtime.tool_dir)?;

    config::save_environment(&bundle.files, &environment, None, args.set_default)?;

    Ok(RunOutput::json(json!({
        "env": environment.id,
        "saved": true,
    }))
    .with_env(&EnvContext {
        env_id: environment.id.clone(),
        effective,
        workspace: None,
    }))
}

fn list(runtime: Runtime, cli: &Cli) -> Result<RunOutput, CosmicError> {
    let setup = Setup::load(runtime, cli, true)?;
    let bundle = setup.bundle()?;
    let default_env = bundle
        .global
        .default_env
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let items: Vec<serde_json::Value> = bundle
        .environments
        .iter()
        .map(|environment| {
            let mut item = environment.to_json_value();
            if let Some(object) = item.as_object_mut() {
                object.remove("appSecret");
                object.remove("monitor_password");
                object.remove("app_token");
                object.remove("access_token");
                object.remove("cookie");
                object.remove("session_cookie");
                object.remove("monitor_cookie");
                object.remove("monitor_csrf_token");
            }
            item["default"] = json!(default_env == Some(environment.id.as_str()));
            item
        })
        .collect();
    Ok(RunOutput::json(json!({ "environments": items })))
}

fn show(
    runtime: Runtime,
    cli: &Cli,
    id: &str,
    show_secrets: bool,
) -> Result<RunOutput, CosmicError> {
    let setup = Setup::load(runtime, cli, true)?;
    let bundle = setup.bundle()?;
    let environment = find_environment(bundle, id)?;
    let effective = config::effective_environment(bundle, id, &setup.runtime.tool_dir)?;
    let mut value = environment.to_json_value();
    if let Some(object) = value.as_object_mut() {
        object.insert(
            "proxy".to_string(),
            json!(effective.proxy.as_deref().map(credentials::mask_proxy_url)),
        );
        object.insert(
            "cacert".to_string(),
            json!(
                effective
                    .cacert
                    .as_ref()
                    .map(|path| path.display().to_string())
            ),
        );
        object.insert(
            "session_required".to_string(),
            json!(effective.session_required),
        );
        object.insert(
            "session_cookie_ref".to_string(),
            json!(effective.session_cookie_ref),
        );
        if !show_secrets {
            object.remove("appSecret");
            object.remove("monitor_password");
            object.remove("app_token");
            object.remove("access_token");
            object.remove("cookie");
            object.remove("session_cookie");
            object.remove("monitor_cookie");
            object.remove("monitor_csrf_token");
        }
    }
    Ok(RunOutput::json(value).with_env(&EnvContext {
        env_id: id.to_string(),
        effective,
        workspace: config::resolve_workspace(None, None, bundle, id, false)?,
    }))
}

/// 按 `--app-secret-stdin` → `--app-secret` → `COSMIC_APP_SECRET` 解析应用密钥。
fn resolve_app_secret(args: &EnvAddArgs) -> Result<Option<String>, CosmicError> {
    if args.app_secret_stdin {
        let mut buffer = String::new();
        std::io::stdin().read_to_string(&mut buffer).map_err(|err| {
            CosmicError::new("INVALID_ARGUMENT", format!("读取标准输入失败：{err}")).with_hint(
                "通过管道向 --app-secret-stdin 提供应用密钥，例如 Get-Content secret.txt | cosmic-dev-tool env add --app-secret-stdin ...",
            )
        })?;
        return parse_secret_buffer(&buffer).map(Some);
    }
    if let Some(secret) = args
        .app_secret
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return Ok(Some(secret.to_string()));
    }
    Ok(std::env::var("COSMIC_APP_SECRET")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty()))
}

fn parse_secret_buffer(buffer: &str) -> Result<String, CosmicError> {
    let secret = buffer.trim();
    if secret.is_empty() {
        return Err(
            CosmicError::new("INVALID_ARGUMENT", "--app-secret-stdin 未读取到应用密钥")
                .with_hint("通过管道向 --app-secret-stdin 提供应用密钥。"),
        );
    }
    Ok(secret.to_string())
}

/// 按 `--monitor-password-stdin` → `--monitor-password` → `COSMIC_MONITOR_PASSWORD` 解析密码。
fn resolve_monitor_password(args: &EnvAddArgs) -> Result<Option<String>, CosmicError> {
    if args.monitor_password_stdin {
        let mut buffer = String::new();
        std::io::stdin().read_to_string(&mut buffer).map_err(|err| {
            CosmicError::new("INVALID_ARGUMENT", format!("读取标准输入失败：{err}")).with_hint(
                "通过管道向 --monitor-password-stdin 提供 Monitor Eye 密码，例如 Get-Content secret.txt | cosmic-dev-tool env add --monitor-password-stdin ...",
            )
        })?;
        let secret = buffer.trim();
        if secret.is_empty() {
            return Err(CosmicError::new(
                "INVALID_ARGUMENT",
                "--monitor-password-stdin 未读取到密码",
            )
            .with_hint("通过管道向 --monitor-password-stdin 提供 Monitor Eye 密码。"));
        }
        return Ok(Some(secret.to_string()));
    }
    if let Some(secret) = args
        .monitor_password
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return Ok(Some(secret.to_string()));
    }
    Ok(std::env::var("COSMIC_MONITOR_PASSWORD")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty()))
}

fn test(runtime: Runtime, cli: &Cli, id: &str) -> Result<RunOutput, CosmicError> {
    let setup = Setup::load(runtime, cli, true)?;
    let bundle = setup.bundle()?;
    find_environment(bundle, id)?;

    let effective = config::effective_environment(bundle, id, &setup.runtime.tool_dir)?;
    let verified = verify_environment(cli, &effective, &setup.runtime.tool_dir)
        .map_err(|err| err.with_execution_env(id.to_string()))?;
    let sql_rows = &verified.sql_rows;
    let sql_status = if sql_rows.is_some() {
        "ok"
    } else {
        setup.reporter.warning(&cosmic_common::error::Warning::new(
            "SQL_API_URL_MISSING",
            format!("环境 {id} 未配置 sql_api_url，已跳过 SQL 验证"),
        ));
        "skipped"
    };

    let mut data = json!({
        "env": id,
        "appToken": "ok",
        "accessToken": "ok",
        "metadata": "ok",
        "sql": sql_status,
        "auth": verified.auth.describe(),
    });
    if cli.verbose
        && let Some(object) = data.get_mut("auth").and_then(|value| value.as_object_mut())
    {
        object.insert("trace".to_string(), json!(verified.auth.trace()));
    }
    Ok(RunOutput::json(data).with_env(&EnvContext {
        env_id: id.to_string(),
        effective,
        workspace: None,
    }))
}

fn find_environment<'a>(
    bundle: &'a ConfigBundle,
    id: &str,
) -> Result<&'a EnvironmentConfig, CosmicError> {
    bundle.environment(id).ok_or_else(|| {
        CosmicError::new("ENV_NOT_FOUND", format!("环境不存在：{id}")).with_details(json!({
            "environments": config::environment_summaries(&bundle.environments),
        }))
    })
}

fn effective_with(
    bundle: &ConfigBundle,
    environment: &EnvironmentConfig,
    tool_dir: &std::path::Path,
) -> Result<cosmic_common::config::EffectiveEnvironment, CosmicError> {
    let mut merged = bundle.clone();
    merged
        .environments
        .retain(|existing| existing.id != environment.id);
    merged.environments.push(environment.clone());
    config::effective_environment(&merged, &environment.id, tool_dir)
}

struct VerifiedEnvironment {
    auth: AuthSession,
    sql_rows: Option<Vec<serde_json::Value>>,
}

/// 鉴权 → 元数据检查 →（可选）SQL 验证；返回鉴权会话与 SQL 行（跳过时为 `None`）。
fn verify_environment(
    cli: &Cli,
    effective: &EffectiveEnvironment,
    tool_dir: &Path,
) -> Result<VerifiedEnvironment, CosmicError> {
    let auth = open_auth(cli, effective, tool_dir)?;
    OnlineMetadata::new(&auth, &effective.domain).fetch_form(VERIFY_FORM)?;

    let Some(sql_api_url) = effective.sql_api_url.as_deref() else {
        return Ok(VerifiedEnvironment {
            auth,
            sql_rows: None,
        });
    };
    guard_read_only(VERIFY_SQL)?;
    let sql_client = CosmicSqlClient::new(&auth, &effective.domain, sql_api_url);
    let result = sql_client.query(VERIFY_DB_ROUTE, VERIFY_SQL)?;
    Ok(VerifiedEnvironment {
        auth,
        sql_rows: Some(result.rows),
    })
}

/// 自助诊断：配置/代理/DNS/TCP/鉴权初始化/元数据端点。
fn doctor(runtime: Runtime, cli: &Cli, id: Option<&str>) -> Result<RunOutput, CosmicError> {
    let setup = Setup::load(runtime, cli, true)?;
    let bundle = setup.bundle()?;
    let mut local_cli = cli.clone();
    if let Some(id) = id.map(str::trim).filter(|value| !value.is_empty()) {
        local_cli.env = Some(id.to_string());
    }
    let ctx = resolve_environment(&local_cli, bundle, &setup.runtime.tool_dir, false)?;
    let effective = &ctx.effective;
    let mut checks: Vec<serde_json::Value> = Vec::new();
    let mut all_ok = true;

    checks.push(json!({
        "name": "config",
        "status": "ok",
        "detail": format!("环境 {} 配置已加载（domain={}）", ctx.env_id, effective.domain),
    }));

    // 代理检查：配置了代理时探测代理主机，不直连目标主机。
    let proxy_raw = cli
        .proxy
        .clone()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            std::env::var("COSMIC_PROXY")
                .ok()
                .filter(|v| !v.trim().is_empty())
        })
        .or_else(|| effective.proxy.clone());
    let (probe_host, probe_port) =
        if let Some(proxy) = proxy_raw.as_deref().filter(|v| !v.trim().is_empty()) {
            let masked = credentials::mask_proxy_url(proxy);
            match parse_host_port(proxy, 80) {
                Some(pair) => {
                    checks.push(json!({
                        "name": "proxy",
                        "status": "ok",
                        "detail": format!("通过代理访问：{masked}"),
                    }));
                    pair
                }
                None => {
                    all_ok = false;
                    checks.push(json!({
                        "name": "proxy",
                        "status": "fail",
                        "detail": format!("代理地址无法解析：{masked}"),
                    }));
                    return Ok(doctor_output(&setup, &ctx, &checks, None, all_ok));
                }
            }
        } else {
            match parse_host_port(&effective.domain, 443) {
                Some(pair) => pair,
                None => {
                    all_ok = false;
                    checks.push(json!({
                        "name": "dns",
                        "status": "fail",
                        "detail": format!("无法从 domain 提取主机名：{}", effective.domain),
                    }));
                    return Ok(doctor_output(&setup, &ctx, &checks, None, all_ok));
                }
            }
        };

    let mut address_ok = false;
    match (probe_host.as_str(), probe_port).to_socket_addrs() {
        Ok(addrs) => {
            let addresses: Vec<String> = addrs.map(|addr| addr.to_string()).collect();
            if addresses.is_empty() {
                all_ok = false;
                checks.push(json!({
                    "name": "dns",
                    "status": "fail",
                    "detail": format!("主机 {probe_host} 未解析到地址"),
                }));
            } else {
                address_ok = true;
                checks.push(json!({
                    "name": "dns",
                    "status": "ok",
                    "detail": format!("{probe_host} -> {}", addresses.join(", ")),
                }));
            }
        }
        Err(err) => {
            all_ok = false;
            checks.push(json!({
                "name": "dns",
                "status": "fail",
                "detail": format!("解析主机 {probe_host} 失败：{err}"),
            }));
        }
    }
    if address_ok {
        let start = Instant::now();
        let connect_result = (probe_host.as_str(), probe_port)
            .to_socket_addrs()
            .ok()
            .and_then(|mut addrs| addrs.next())
            .ok_or_else(|| "没有可用地址".to_string())
            .and_then(|addr| {
                std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(5))
                    .map_err(|err| err.to_string())
            });
        match connect_result {
            Ok(_) => checks.push(json!({
                "name": "tcp",
                "status": "ok",
                "detail": format!("{probe_host}:{probe_port} 连接成功（{}ms）", start.elapsed().as_millis()),
            })),
            Err(err) => {
                all_ok = false;
                checks.push(json!({
                    "name": "tcp",
                    "status": "fail",
                    "detail": format!("{probe_host}:{probe_port} 连接失败：{err}"),
                }));
            }
        }
    }

    if effective
        .domain
        .trim()
        .to_ascii_lowercase()
        .starts_with("https://")
    {
        let tls_result = HttpOptions::resolve(
            proxy_raw.clone(),
            cli.cacert.clone().or_else(|| effective.cacert.clone()),
        )
        .and_then(|http_options| HttpClient::with_options(5, &http_options))
        .and_then(|http| {
            let url = format!("{}/", effective.domain.trim_end_matches('/'));
            http.get(&url, &[], "env.doctor")
        });
        match tls_result {
            Ok(response) => checks.push(json!({
                "name": "tls",
                "status": "ok",
                "detail": format!("HTTPS 证书链与 TLS 握手成功（HTTP {}）", response.status),
            })),
            Err(err) => {
                all_ok = false;
                checks.push(json!({
                    "name": "tls",
                    "status": "fail",
                    "code": err.code,
                    "detail": err.message,
                    "hint": err.hint,
                }));
            }
        }
    } else {
        checks.push(json!({
            "name": "tls",
            "status": "skipped",
            "detail": "非 HTTPS 环境，跳过证书链检查",
        }));
    }

    let gateway_sso = effective.session_required || effective.session_cookie_ref.is_some();
    checks.push(json!({
        "name": "gateway",
        "status": "ok",
        "detail": if gateway_sso {
            "环境声明受 SSO 网关保护（session_required/session_cookie_ref）"
        } else {
            "环境未声明 SSO 网关保护（未配置 session_required/session_cookie_ref）"
        },
    }));

    let auth = match open_auth(&local_cli, effective, &setup.runtime.tool_dir) {
        Ok(auth) => {
            checks.push(json!({
                "name": "auth",
                "status": "ok",
                "detail": format!("鉴权提供方：{}", auth.describe().provider),
            }));
            Some(auth)
        }
        Err(err) => {
            all_ok = false;
            checks.push(json!({
                "name": "auth",
                "status": "fail",
                "code": err.code,
                "detail": err.message,
            }));
            None
        }
    };
    if let Some(auth) = &auth {
        match OnlineMetadata::new(auth, &effective.domain).fetch_form(VERIFY_FORM) {
            Ok(_) => checks.push(json!({
                "name": "metadata",
                "status": "ok",
                "detail": format!("表单 {VERIFY_FORM} 元数据获取成功"),
            })),
            Err(err) => {
                all_ok = false;
                checks.push(json!({
                    "name": "metadata",
                    "status": "fail",
                    "code": err.code,
                    "detail": err.message,
                    "hint": err.hint,
                }));
            }
        }
    }
    Ok(doctor_output(&setup, &ctx, &checks, auth.as_ref(), all_ok))
}

fn doctor_output(
    _setup: &Setup,
    ctx: &EnvContext,
    checks: &[serde_json::Value],
    auth: Option<&AuthSession>,
    ok: bool,
) -> RunOutput {
    let gateway_sso = ctx.effective.session_required || ctx.effective.session_cookie_ref.is_some();
    let auth_provider = auth.map(|auth| auth.describe().provider);
    let mut data = json!({
        "env": ctx.env_id,
        "ok": ok,
        "checks": checks,
        "gatewaySso": gateway_sso,
        "authProvider": auth_provider,
    });
    if let Some(auth) = auth {
        data["auth"] = serde_json::to_value(auth.describe()).unwrap_or(serde_json::Value::Null);
        data["trace"] = json!(auth.trace());
    }
    RunOutput::json(data).with_env(ctx)
}

fn parse_host_port(domain_or_url: &str, default_port: u16) -> Option<(String, u16)> {
    let text = domain_or_url.trim();
    let rest = if let Some((scheme, rest)) = text.split_once("://") {
        match scheme.to_ascii_lowercase().as_str() {
            "http" | "socks4" | "socks4a" | "socks5" | "socks5h" | "ws" => rest,
            _ => rest,
        }
    } else {
        text
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    if authority.is_empty() {
        return None;
    }
    let default = if text.to_ascii_lowercase().starts_with("http://") {
        80
    } else {
        default_port
    };
    if let Some(stripped) = authority.strip_prefix('[') {
        let (host, tail) = stripped.split_once(']')?;
        let port = tail
            .strip_prefix(':')
            .and_then(|value| value.parse::<u16>().ok())
            .unwrap_or(default);
        return Some((host.to_string(), port));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if port.parse::<u16>().is_ok() => {
            Some((host.to_string(), port.parse::<u16>().ok()?))
        }
        _ => Some((authority.to_string(), default)),
    }
}
