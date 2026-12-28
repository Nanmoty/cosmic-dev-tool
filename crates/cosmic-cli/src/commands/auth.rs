//! `auth` 子命令：会话凭据状态、清除、导入浏览器会话 Cookie。

use std::io::Read;

use serde_json::json;

use cosmic_common::Warning;
use cosmic_common::browser::extract_browser_cookies;
use cosmic_common::cookie::parse_cookie_header;
use cosmic_common::credentials;
use cosmic_common::error::CosmicError;
use cosmic_common::utils::now_epoch_seconds;

use crate::cli::{AuthAction, AuthImportCookieArgs};
use crate::context::{RunOutput, Runtime, Setup, display_path, open_auth, resolve_environment};

/// 过期前提醒阈值（秒）。
const EXPIRY_WARNING_SECONDS: i64 = 24 * 60 * 60;

/// 执行 `auth` 子命令。
pub fn run(
    runtime: Runtime,
    cli: &crate::cli::Cli,
    action: AuthAction,
) -> Result<RunOutput, CosmicError> {
    let setup = Setup::load(runtime, cli, true)?;
    let bundle = setup.bundle()?;
    let ctx = resolve_environment(cli, bundle, &setup.runtime.tool_dir, false)?;
    match action {
        AuthAction::Status => status(cli, &ctx, &setup),
        AuthAction::Clear => clear(&ctx, &setup),
        AuthAction::ImportCookie(args) => import_cookie(cli, &ctx, &args, &setup),
    }
}

fn credential_key(effective: &cosmic_common::config::EffectiveEnvironment) -> String {
    effective
        .session_cookie_ref
        .clone()
        .unwrap_or_else(|| format!("{}:session", effective.id))
}

fn status(
    cli: &crate::cli::Cli,
    ctx: &crate::context::EnvContext,
    setup: &Setup,
) -> Result<RunOutput, CosmicError> {
    let auth = ctx.attach(open_auth(cli, &ctx.effective, &setup.runtime.tool_dir))?;
    let mut data = serde_json::to_value(auth.describe())
        .map_err(|err| CosmicError::internal(format!("序列化鉴权状态失败：{err}")))?;
    let now = now_epoch_seconds();
    if let Some(object) = data.as_object_mut() {
        object.insert("env".into(), json!(ctx.env_id));
        object.insert(
            "credentialStorePath".into(),
            json!(display_path(&credentials::credentials_path(
                &setup.runtime.tool_dir
            ))),
        );
        if let Some(expires) = object
            .get("cookieExpiresAt")
            .and_then(serde_json::Value::as_i64)
        {
            object.insert(
                "cookieRemainingSeconds".into(),
                json!((expires - now).max(0)),
            );
        }
        if let Some(expires) = object
            .get("accessTokenExpiresAt")
            .and_then(serde_json::Value::as_i64)
        {
            object.insert(
                "accessTokenRemainingSeconds".into(),
                json!((expires - now).max(0)),
            );
        }
    }
    let mut output = RunOutput::json(data);
    output.env = Some(ctx.env_id.clone());
    Ok(output)
}

fn clear(ctx: &crate::context::EnvContext, setup: &Setup) -> Result<RunOutput, CosmicError> {
    let key = credential_key(&ctx.effective);
    let mut store = ctx.attach(credentials::load_store(&setup.runtime.tool_dir))?;
    let removed = store.remove_entry(&key);
    if removed {
        ctx.attach(credentials::save_store(&setup.runtime.tool_dir, &store))?;
    }
    let mut output = RunOutput::json(json!({
        "env": ctx.env_id,
        "removed": removed,
        "credentialKey": key,
    }));
    output.env = Some(ctx.env_id.clone());
    Ok(output)
}

fn import_cookie(
    cli: &crate::cli::Cli,
    ctx: &crate::context::EnvContext,
    args: &AuthImportCookieArgs,
    setup: &Setup,
) -> Result<RunOutput, CosmicError> {
    if !args.stdin && args.from_browser.is_none() {
        return Err(CosmicError::new(
            "INVALID_ARGUMENT",
            "需要指定 --stdin 或 --from-browser edge|chrome",
        )
        .with_hint(
            "例如：type cookies.txt | cosmic-dev-tool auth import-cookie --env <id> --stdin",
        ));
    }
    let now = now_epoch_seconds();
    let (cookie_text, expires_at, source, warning) = if let Some(browser) = &args.from_browser {
        let host = match args.domain.as_deref() {
            Some(host) => host.to_string(),
            None => host_of_domain(&ctx.effective.domain)?,
        };
        let extracted = ctx.attach(extract_browser_cookies(browser, &host))?;
        if let Some(pos) = cookie_text_preview(&extracted.header) {
            setup.reporter.debug(
                "auth.import-cookie",
                &format!(
                    "从 {browser} 只读提取 Cookie：{pos}（{} 条）",
                    extracted.count
                ),
            );
        }
        let mut expires_at = extracted.expires_at.or(args.expires_at);
        if let (Some(computed), Some(explicit)) = (extracted.expires_at, args.expires_at) {
            expires_at = Some(computed.min(explicit));
        }
        (
            extracted.header,
            expires_at,
            format!("browser:{browser}"),
            extracted.skipped,
        )
    } else {
        let mut buffer = String::new();
        std::io::stdin()
            .read_to_string(&mut buffer)
            .map_err(|err| {
                CosmicError::new(
                    "AUTH_COOKIE_FILE_READ_FAILED",
                    format!("读取标准输入失败：{err}"),
                )
            })?;
        (
            buffer.trim().to_string(),
            args.expires_at,
            "stdin".to_string(),
            0,
        )
    };
    let trimmed = cookie_text.trim();
    if trimmed.is_empty() {
        return Err(CosmicError::new(
            "AUTH_INVALID_COOKIE",
            "导入的 Cookie 内容为空",
        ));
    }
    let parsed = parse_cookie_header(trimmed)?;
    if parsed.is_empty() {
        return Err(CosmicError::new(
            "AUTH_INVALID_COOKIE",
            "导入的 Cookie 内容为空",
        ));
    }
    if let Some(expires) = expires_at
        && expires <= now
    {
        return Err(
            CosmicError::new("AUTH_COOKIE_EXPIRED", "导入的会话 Cookie 已过期")
                .with_details(json!({ "env": ctx.env_id, "cookieExpiresAt": expires }))
                .with_hint("在浏览器重新登录后再次导入。"),
        );
    }
    let expires_soon = expires_at.is_some_and(|expires| expires - now < EXPIRY_WARNING_SECONDS);

    let key = credential_key(&ctx.effective);
    let persist = !(cli.no_persist || cosmic_common::paths::env_flag("COSMIC_NO_PERSIST"));
    if persist {
        let mut store = ctx.attach(credentials::load_store(&setup.runtime.tool_dir))?;
        let mut entry = store.entry(&key).cloned().unwrap_or_default();
        entry.cookie = Some(trimmed.to_string());
        entry.cookie_expires_at = expires_at;
        entry.domain = Some(ctx.effective.domain.clone());
        store.set_entry(&key, entry);
        ctx.attach(credentials::save_store(&setup.runtime.tool_dir, &store))?;
    }

    if expires_soon {
        setup.reporter.warning(&Warning::new(
            "AUTH_COOKIE_EXPIRING",
            format!(
                "导入的会话 Cookie 将在 {} 秒内过期，建议重新登录浏览器后导入。",
                expires_at
                    .map(|expires| (expires - now).max(0))
                    .unwrap_or(0)
            ),
        ));
    }
    let mut output = RunOutput::json(json!({
        "env": ctx.env_id,
        "imported": true,
        "persisted": persist,
        "cookieCount": parsed.len(),
        "cookieNames": parsed.keys().collect::<Vec<_>>(),
        "credentialKey": key,
        "source": source,
        "expiresAt": expires_at,
        "expiresSoon": expires_soon,
        "skipped": warning,
        "credentialStorePath": display_path(&credentials::credentials_path(&setup.runtime.tool_dir)),
    }));
    output.env = Some(ctx.env_id.clone());
    // 防止未使用导入告警字段。
    let _ = &output.body;
    Ok(output)
}

fn host_of_domain(domain: &str) -> Result<String, CosmicError> {
    let domain = domain.trim();
    let rest = domain
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(domain);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(stripped) = authority.strip_prefix('[') {
        stripped.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        return Err(CosmicError::new(
            "CONFIG_INVALID_DOMAIN",
            format!("环境 domain 非法，无法提取主机名：{domain}"),
        ));
    }
    Ok(host.to_ascii_lowercase())
}

fn cookie_text_preview(header: &str) -> Option<String> {
    let names: Vec<&str> = header
        .split(';')
        .filter_map(|segment| segment.trim().split_once('=').map(|(name, _)| name.trim()))
        .filter(|name| !name.is_empty())
        .collect();
    if names.is_empty() {
        None
    } else {
        Some(names.join(", "))
    }
}
