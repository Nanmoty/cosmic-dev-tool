//! Monitor Eye 命令：登录、日志查询、注销与状态。

use std::path::Path;

use serde_json::{Map, Value, json};

use cosmic_common::error::CosmicError;
use cosmic_common::paths;
use cosmic_monitor::{
    LogQueryParams, LoginOptions, MonitorClient, analyze_logs, validate_query_params,
};

use crate::cli::{Cli, MonitorAction, MonitorAuthArgs, MonitorLoginArgs, MonitorQueryArgs};
use crate::context::{MonitorContext, RunOutput, Runtime, Setup, resolve_monitor_environment};

/// `monitor` 命令入口。
pub fn run(runtime: Runtime, cli: &Cli, action: MonitorAction) -> Result<RunOutput, CosmicError> {
    let setup = Setup::load(runtime, cli, true)?;
    let ctx = resolve_monitor_environment(cli, setup.bundle()?)?;
    let result = match action {
        MonitorAction::Login(args) => login(&setup, &ctx, &args),
        MonitorAction::Query(args) => query(&setup, &ctx, &args),
        MonitorAction::Logout => logout(&setup, &ctx),
        MonitorAction::Status => status(&setup, &ctx),
    };
    let output = ctx.attach(result)?;
    Ok(output.with_env_id(ctx.env_id))
}

fn client_for(ctx: &MonitorContext, tool_dir: &Path) -> Result<MonitorClient, CosmicError> {
    let environment = &ctx.environment;
    MonitorClient::new(
        &environment.monitor_base_url(),
        &ctx.env_id,
        environment.monitor_user.as_deref().unwrap_or(""),
        environment.monitor_password.as_deref().unwrap_or(""),
        tool_dir.to_path_buf(),
        environment.http_timeout_seconds,
    )
}

fn login_options(auth: &MonitorAuthArgs) -> LoginOptions {
    LoginOptions {
        force_relogin: auth.force_relogin,
        captcha: trimmed(auth.captcha.as_deref()),
        login_id: trimmed(auth.login_id.as_deref()),
        captcha_image: auth
            .captcha_image
            .as_deref()
            .map(|path| paths::absolute(path.to_path_buf())),
    }
}

fn login(
    setup: &Setup,
    ctx: &MonitorContext,
    args: &MonitorLoginArgs,
) -> Result<RunOutput, CosmicError> {
    let client = client_for(ctx, &setup.runtime.tool_dir)?;
    let outcome = client.login(&login_options(&args.auth))?;
    setup.reporter.debug(
        "monitor.login",
        &format!(
            "env={} reused={} cached={}",
            ctx.env_id, outcome.reused, outcome.cached
        ),
    );
    Ok(RunOutput::json(json!({
        "env": ctx.env_id,
        "monitorUrl": client.base_url(),
        "username": client.username(),
        "sessionReused": outcome.reused,
        "sessionCached": outcome.cached,
    })))
}

fn logout(setup: &Setup, ctx: &MonitorContext) -> Result<RunOutput, CosmicError> {
    let client = client_for(ctx, &setup.runtime.tool_dir)?;
    let cleared = client.logout()?;
    setup.reporter.debug(
        "monitor.logout",
        &format!("env={} cleared={cleared}", ctx.env_id),
    );
    Ok(RunOutput::json(json!({
        "env": ctx.env_id,
        "monitorUrl": client.base_url(),
        "username": client.username(),
        "cleared": cleared,
    })))
}

fn status(setup: &Setup, ctx: &MonitorContext) -> Result<RunOutput, CosmicError> {
    let client = client_for(ctx, &setup.runtime.tool_dir)?;
    let status = client.status();
    setup.reporter.debug(
        "monitor.status",
        &format!(
            "env={} cached={} expired={} valid={}",
            ctx.env_id, status.cached, status.expired, status.valid
        ),
    );
    Ok(RunOutput::json(json!({
        "env": ctx.env_id,
        "monitorUrl": client.base_url(),
        "username": client.username(),
        "cached": status.cached,
        "expired": status.expired,
        "valid": status.valid,
    })))
}

fn query(
    setup: &Setup,
    ctx: &MonitorContext,
    args: &MonitorQueryArgs,
) -> Result<RunOutput, CosmicError> {
    let params = LogQueryParams {
        trace_id: trimmed(args.trace_id.as_deref()),
        keyword: trimmed(args.keyword.as_deref()),
        start_time: trimmed(args.start_time.as_deref()),
        hours: args.hours,
        size: args.size,
    };
    validate_query_params(&params)?;

    let options = login_options(&args.auth);
    let client = client_for(ctx, &setup.runtime.tool_dir)?;
    let login_outcome = client.login(&options)?;
    let mut session = login_outcome.session;
    let outcome = client.query_logs(&mut session, &params, &options)?;
    let analysis = analyze_logs(&outcome.records, params.trace_id.as_deref());
    let raw_limit = args.raw.unwrap_or(0);
    let raw_returned = raw_limit.min(outcome.records.len());

    setup.reporter.debug(
        "monitor.query",
        &format!(
            "env={} start={} end={} records={} serverRecords={} fallback={} relogged={} sessionReused={}",
            ctx.env_id,
            outcome.start_iso,
            outcome.end_iso,
            outcome.records.len(),
            outcome.server_record_count,
            outcome.keyword_fallback,
            outcome.relogged,
            login_outcome.reused
        ),
    );

    let mut data = Map::new();
    data.insert("env".to_string(), Value::String(ctx.env_id.clone()));
    data.insert(
        "monitorUrl".to_string(),
        Value::String(client.base_url().to_string()),
    );
    data.insert(
        "username".to_string(),
        Value::String(client.username().to_string()),
    );
    data.insert("traceId".to_string(), option_string(&params.trace_id));
    data.insert("keyword".to_string(), option_string(&params.keyword));
    data.insert(
        "timeRange".to_string(),
        json!({ "start": &outcome.start_iso, "end": &outcome.end_iso }),
    );
    data.insert("sessionReused".to_string(), json!(login_outcome.reused));
    data.insert("sessionRelogged".to_string(), json!(outcome.relogged));
    data.insert(
        "recordCount".to_string(),
        json!(outcome.records.len() as u64),
    );
    data.insert(
        "serverRecordCount".to_string(),
        json!(outcome.server_record_count as u64),
    );
    data.insert(
        "keywordFallback".to_string(),
        json!(outcome.keyword_fallback),
    );
    data.insert("rawReturned".to_string(), json!(raw_returned as u64));
    data.insert(
        "analysis".to_string(),
        serde_json::to_value(&analysis).map_err(|err| {
            CosmicError::internal(format!("序列化 Monitor Eye 分析结果失败：{err}"))
        })?,
    );
    if raw_returned > 0 {
        data.insert(
            "records".to_string(),
            Value::Array(outcome.records[..raw_returned].to_vec()),
        );
    }
    Ok(RunOutput::json(Value::Object(data)))
}

fn trimmed(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn option_string(value: &Option<String>) -> Value {
    match value {
        Some(text) => Value::String(text.clone()),
        None => Value::Null,
    }
}
