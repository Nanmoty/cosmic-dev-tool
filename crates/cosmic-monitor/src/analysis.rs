//! Monitor Eye 日志结构化分析。
//!
//! 规则与既有 Python `analyze_logs()` 保持一致，字段名与语义属于输出契约。

use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value};

static BIZ_ERROR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)扫描失败|校验失败|审核失败|保存失败|提交失败|操作失败|处理失败|调用失败|执行失败|异常|错误|失败|拒绝|禁止|不能|NPE|NullPointer|IllegalArgument|非法|不存在|未找到|已存在|已过期|状态非|超时|timeout|time out|权限不足|customEvent|unexpected|not allowed",
    )
    .expect("valid business error regex")
});
static STATICS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\w[\w\s]*?):\s*执行次数:(\d+),总时间:(\d+)毫秒,平均时间:([\d.]+)毫秒")
        .expect("valid statics regex")
});
static SQL_COST_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"#cost:(\d+)ms").expect("valid SQL cost regex"));
static SQL_DS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"sql@([\w.-]+)").expect("valid SQL datasource regex"));
static BUILD_TOTAL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"all-use-time=(\d+)").expect("valid build tree regex"));
static BUILD_QUERY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"query-initData=(\d+)").expect("valid build tree regex"));
static BUILD_ZIP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"zip time=(\d+)").expect("valid build tree regex"));
static BUILD_SIZE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"before-zip-size=(\d+)").expect("valid build tree regex"));
static TRACE_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b([0-9a-f]{16,32})\b").expect("valid trace regex"));

/// ERROR 级别日志条目。
#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
pub struct ErrorEntry {
    /// 截断后的消息。
    pub message: String,
    /// 类名。
    #[serde(rename = "className")]
    pub class_name: String,
    /// 方法名。
    #[serde(rename = "methodName")]
    pub method_name: String,
    /// 日志时间。
    pub time: String,
    /// 耗时。
    pub cost: i64,
}

/// 业务报错条目（非 ERROR 级别）。
#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
pub struct BusinessErrorEntry {
    /// 截断后的消息。
    pub message: String,
    /// 类名。
    #[serde(rename = "className")]
    pub class_name: String,
    /// 方法名。
    #[serde(rename = "methodName")]
    pub method_name: String,
    /// 日志时间。
    pub time: String,
    /// 耗时。
    pub cost: i64,
    /// 日志级别。
    pub level: String,
}

/// SQL 耗时记录。
#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
pub struct SqlEntry {
    /// 耗时（毫秒）。
    pub cost: i64,
    /// 数据源。
    pub datasource: String,
    /// 截断后的 SQL 正文。
    pub sql: String,
    /// 日志时间。
    pub time: String,
}

/// BuildTree 性能信息。
#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
pub struct BuildTree {
    /// all-use-time。
    pub total: i64,
    /// query-initData。
    pub query: i64,
    /// zip time。
    pub zip: i64,
    /// before-zip-size。
    pub size: i64,
}

/// 性能摘要。
#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
pub struct Summary {
    /// 总耗时。
    pub total_cost_ms: i64,
    /// BuildTree 总耗时。
    pub build_tree_total_ms: i64,
    /// 慢 SQL 数量（cost >= 100）。
    pub slow_sql_count: i64,
    /// RPC 中 DB/jdbc 最大耗时。
    pub db_cost_ms: i64,
    /// Redis 调用次数。
    pub redis_count: i64,
    /// Redis 总耗时。
    pub redis_ms: i64,
    /// ERROR 日志数量。
    pub error_count: i64,
    /// Web 总耗时。
    pub web_cost_ms: i64,
    /// RPC 总耗时。
    pub rpc_cost_ms: i64,
}

/// 分析结果。
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AnalysisResult {
    /// 记录总数。
    pub total: usize,
    /// 查询使用的 TraceId。
    pub trace_id: Option<String>,
    /// ERROR 级别日志。
    pub errors: Vec<ErrorEntry>,
    /// 业务报错日志。
    pub business_errors: Vec<BusinessErrorEntry>,
    /// SQL 记录（按耗时降序）。
    pub sqls: Vec<SqlEntry>,
    /// BuildTree 记录。
    pub build_trees: Vec<BuildTree>,
    /// 上下文信息。
    pub context: Map<String, Value>,
    /// 性能摘要。
    pub summary: Summary,
}

#[derive(Debug, Clone)]
struct StaticsItem {
    name: String,
    count: i64,
    total_ms: i64,
}

/// 分析 Monitor Eye 原始日志记录。
pub fn analyze_logs(records: &[Value], trace_id: Option<&str>) -> AnalysisResult {
    let mut result = AnalysisResult {
        total: records.len(),
        trace_id: trace_id.map(str::to_string),
        errors: Vec::new(),
        business_errors: Vec::new(),
        sqls: Vec::new(),
        build_trees: Vec::new(),
        context: Map::new(),
        summary: Summary::default(),
    };

    let mut web_cost = 0_i64;
    let mut rpc_cost = 0_i64;
    let mut web_statics: Vec<StaticsItem> = Vec::new();
    let mut rpc_statics: Vec<StaticsItem> = Vec::new();

    for record in records {
        let Some(object) = record.as_object() else {
            continue;
        };
        let raw_message = format!(
            "{}{}",
            string_field(object, "message"),
            string_field(object, "message2")
        );
        let msg = html_escape::decode_html_entities(&raw_message).into_owned();
        let class_name = string_field(object, "className");
        let method_name = string_field(object, "methodName");
        let cost = int_field(object, "cost");
        let time = string_field(object, "time");
        let level = string_field(object, "level");

        if let Some(tags) = object.get("logtags").and_then(Value::as_object)
            && !tags.is_empty()
        {
            let current_form_id = result
                .context
                .get("formId")
                .and_then(Value::as_str)
                .unwrap_or("");
            if result.context.is_empty() || current_form_id.is_empty() {
                let mut candidate = Map::new();
                for key in [
                    "formId", "formName", "opKey", "opMethod", "appId", "userName", "tenantId",
                ] {
                    candidate.insert(
                        key.to_string(),
                        Value::String(string_field(tags, key).to_string()),
                    );
                }
                candidate.insert(
                    "instanceId".to_string(),
                    Value::String(string_field(object, "instanceId").to_string()),
                );
                candidate.insert(
                    "ip".to_string(),
                    Value::String(string_field(object, "ip").to_string()),
                );
                candidate.insert(
                    "appName".to_string(),
                    Value::String(string_field(object, "appName").to_string()),
                );
                let candidate_form_id = candidate
                    .get("formId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !candidate_form_id.is_empty() || result.context.is_empty() {
                    result.context = candidate;
                }
            }
        }

        if level == "ERROR" {
            result.errors.push(ErrorEntry {
                message: take_chars(&msg, 500),
                class_name: class_name.to_string(),
                method_name: method_name.to_string(),
                time: time.to_string(),
                cost,
            });
        }

        if level != "ERROR"
            && BIZ_ERROR_RE.is_match(&msg)
            && !result
                .errors
                .iter()
                .any(|err| err.time == time && err.class_name == class_name)
        {
            result.business_errors.push(BusinessErrorEntry {
                message: take_chars(&msg, 500),
                class_name: class_name.to_string(),
                method_name: method_name.to_string(),
                time: time.to_string(),
                cost,
                level: level.to_string(),
            });
        }

        if class_name.contains("SlowLogger") {
            if msg.contains("SlowLogger-WEB") {
                web_cost = cost;
                web_statics = parse_statics(&msg);
            } else if msg.contains("SlowLogger-RPC") {
                rpc_cost = cost;
                rpc_statics = parse_statics(&msg);
            }
        } else if class_name == "kd.bos.db.BaseDB" || method_name == "logSQLCost" {
            let sql_cost = SQL_COST_RE
                .captures(&msg)
                .and_then(|caps| caps.get(1))
                .and_then(|value| value.as_str().parse::<i64>().ok())
                .unwrap_or(cost);
            let datasource = SQL_DS_RE
                .captures(&msg)
                .and_then(|caps| caps.get(1))
                .map(|value| value.as_str().to_string())
                .unwrap_or_default();
            let mut sql_lines = Vec::new();
            let mut past_header = false;
            for line in msg.split('\n') {
                if line.contains("#cost:") {
                    past_header = true;
                    continue;
                }
                if past_header {
                    sql_lines.push(line);
                }
            }
            result.sqls.push(SqlEntry {
                cost: sql_cost,
                datasource,
                sql: take_chars(sql_lines.join("\n").trim(), 1000),
                time: time.to_string(),
            });
        } else if class_name.contains("TreeBuilder")
            || take_chars(&msg, 80).to_lowercase().contains("buildtree")
        {
            result.build_trees.push(BuildTree {
                total: regex_i64(&BUILD_TOTAL_RE, &msg),
                query: regex_i64(&BUILD_QUERY_RE, &msg),
                zip: regex_i64(&BUILD_ZIP_RE, &msg),
                size: regex_i64(&BUILD_SIZE_RE, &msg),
            });
        }
    }

    result.sqls.sort_by_key(|left| std::cmp::Reverse(left.cost));

    let build_tree_total_ms = result.build_trees.iter().map(|item| item.total).sum();
    let slow_sql_count = result.sqls.iter().filter(|item| item.cost >= 100).count() as i64;
    let db_cost_ms = rpc_statics
        .iter()
        .filter(|item| item.name == "DB" || item.name == "jdbc")
        .map(|item| item.total_ms)
        .max()
        .unwrap_or(0);
    let mut redis_count = 0_i64;
    let mut redis_ms = 0_i64;
    for item in rpc_statics.iter().chain(web_statics.iter()) {
        if item.name.contains("edis") {
            redis_count += item.count;
            redis_ms += item.total_ms;
        }
    }
    let total_cost_ms = if web_cost != 0 { web_cost } else { rpc_cost };
    result.summary = Summary {
        total_cost_ms,
        build_tree_total_ms,
        slow_sql_count,
        db_cost_ms,
        redis_count,
        redis_ms,
        error_count: result.errors.len() as i64,
        web_cost_ms: web_cost,
        rpc_cost_ms: rpc_cost,
    };

    result
}

/// 从错误文本中提取 TraceId（16-32 位十六进制）。
pub fn extract_trace_id(text: &str) -> Option<String> {
    TRACE_ID_RE
        .captures(text)
        .and_then(|caps| caps.get(1))
        .map(|value| value.as_str().to_string())
}

fn parse_statics(msg: &str) -> Vec<StaticsItem> {
    STATICS_RE
        .captures_iter(msg)
        .filter_map(|caps| {
            let name = caps.get(1)?.as_str().trim().to_string();
            let count = caps.get(2)?.as_str().parse::<i64>().ok()?;
            let total_ms = caps.get(3)?.as_str().parse::<i64>().ok()?;
            Some(StaticsItem {
                name,
                count,
                total_ms,
            })
        })
        .collect()
}

fn regex_i64(pattern: &Regex, text: &str) -> i64 {
    pattern
        .captures(text)
        .and_then(|caps| caps.get(1))
        .and_then(|value| value.as_str().parse::<i64>().ok())
        .unwrap_or(0)
}

fn string_field<'a>(object: &'a Map<String, Value>, key: &str) -> &'a str {
    object.get(key).and_then(Value::as_str).unwrap_or("")
}

fn int_field(object: &Map<String, Value>, key: &str) -> i64 {
    match object.get(key) {
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|value| value as i64))
            .unwrap_or(0),
        Some(Value::String(text)) => text.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

fn take_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn analyze_logs_matches_python_rules() {
        let long_error = format!("异常 {} &amp; {}", "a".repeat(600), "b".repeat(20));
        let records = vec![
            json!({
                "level": "ERROR",
                "className": "com.demo.Service",
                "methodName": "doWork",
                "time": "2026-12-24 10:00:00",
                "cost": 12,
                "message": "请求失败 &lt;tag&gt;",
                "message2": " &amp; 尾",
                "logtags": {
                    "formId": "demo_form",
                    "formName": "演示表单",
                    "opKey": "save",
                    "opMethod": "save",
                    "appId": "demo_app",
                    "userName": "admin",
                    "tenantId": "ierp"
                },
                "instanceId": "node-1",
                "ip": "10.0.0.1",
                "appName": "bos"
            }),
            json!({
                "level": "WARN",
                "className": "com.demo.Service",
                "methodName": "doWork",
                "time": "2026-12-24 10:00:00",
                "cost": 5,
                "message": "同时间同类名失败，应去重"
            }),
            json!({
                "level": "INFO",
                "className": "com.demo.Other",
                "methodName": "run",
                "time": "2026-12-24 10:00:01",
                "cost": 3,
                "message": "业务校验失败"
            }),
            json!({
                "level": "INFO",
                "className": "com.demo.SlowLogger",
                "methodName": "write",
                "time": "2026-12-24 10:00:02",
                "cost": 500,
                "message": "SlowLogger-WEB Total: 执行次数:1,总时间:500毫秒,平均时间:500.0毫秒 Redis: 执行次数:3,总时间:15毫秒,平均时间:5.0毫秒"
            }),
            json!({
                "level": "INFO",
                "className": "com.demo.SlowLogger",
                "methodName": "write",
                "time": "2026-12-24 10:00:03",
                "cost": 450,
                "message": "SlowLogger-RPC | DB: 执行次数:2,总时间:250毫秒,平均时间:125.0毫秒 jdbc: 执行次数:1,总时间:50毫秒,平均时间:50.0毫秒 Redis: 执行次数:2,总时间:20毫秒,平均时间:10.0毫秒"
            }),
            json!({
                "level": "INFO",
                "className": "kd.bos.db.BaseDB",
                "methodName": "logSQLCost",
                "time": "2026-12-24 10:00:04",
                "cost": 99,
                "message": "执行SQL #cost:120ms sql@datasource1\nSELECT col FROM t_demo WHERE id = 1\nORDER BY fid"
            }),
            json!({
                "level": "INFO",
                "className": "com.demo.Other",
                "methodName": "logSQLCost",
                "time": "2026-12-24 10:00:05",
                "cost": 30,
                "message": "#cost:30ms sql@ds2\nSELECT 1"
            }),
            json!({
                "level": "INFO",
                "className": "com.demo.TreeBuilder",
                "methodName": "build",
                "time": "2026-12-24 10:00:06",
                "cost": 10,
                "message": "buildtree all-use-time=80 query-initData=20 zip time=5 before-zip-size=1024"
            }),
            json!({
                "level": "ERROR",
                "className": "com.demo.Truncate",
                "methodName": "boom",
                "time": "2026-12-24 10:00:07",
                "cost": 1,
                "message": long_error
            }),
        ];

        let analysis = analyze_logs(&records, Some("bf94dffc1e3146ce"));
        assert_eq!(analysis.total, 9);
        assert_eq!(analysis.trace_id.as_deref(), Some("bf94dffc1e3146ce"));
        assert_eq!(analysis.errors.len(), 2);
        assert_eq!(analysis.errors[0].message, "请求失败 <tag> & 尾");
        assert_eq!(analysis.errors[0].class_name, "com.demo.Service");
        assert_eq!(analysis.errors[0].method_name, "doWork");
        assert_eq!(analysis.errors[1].message.chars().count(), 500);

        assert_eq!(analysis.business_errors.len(), 1);
        assert_eq!(analysis.business_errors[0].message, "业务校验失败");
        assert_eq!(analysis.business_errors[0].level, "INFO");

        assert_eq!(analysis.sqls.len(), 2);
        assert_eq!(analysis.sqls[0].cost, 120);
        assert_eq!(analysis.sqls[0].datasource, "datasource1");
        assert_eq!(
            analysis.sqls[0].sql,
            "SELECT col FROM t_demo WHERE id = 1\nORDER BY fid"
        );
        assert_eq!(analysis.sqls[1].cost, 30);
        assert_eq!(analysis.sqls[1].datasource, "ds2");

        assert_eq!(
            analysis.build_trees,
            vec![BuildTree {
                total: 80,
                query: 20,
                zip: 5,
                size: 1024,
            }]
        );

        assert_eq!(analysis.context["formId"], "demo_form");
        assert_eq!(analysis.context["formName"], "演示表单");
        assert_eq!(analysis.context["instanceId"], "node-1");
        assert_eq!(analysis.context["ip"], "10.0.0.1");
        assert_eq!(analysis.context["appName"], "bos");

        assert_eq!(
            analysis.summary,
            Summary {
                total_cost_ms: 500,
                build_tree_total_ms: 80,
                slow_sql_count: 1,
                db_cost_ms: 250,
                redis_count: 5,
                redis_ms: 35,
                error_count: 2,
                web_cost_ms: 500,
                rpc_cost_ms: 450,
            }
        );
    }

    #[test]
    fn analyze_empty_records_keeps_contract() {
        let analysis = analyze_logs(&[], None);
        assert_eq!(analysis.total, 0);
        assert!(analysis.trace_id.is_none());
        assert!(analysis.errors.is_empty());
        assert!(analysis.business_errors.is_empty());
        assert!(analysis.sqls.is_empty());
        assert!(analysis.build_trees.is_empty());
        assert!(analysis.context.is_empty());
        assert_eq!(analysis.summary, Summary::default());
        let value = serde_json::to_value(&analysis).expect("serialize");
        assert_eq!(
            value,
            json!({
                "total": 0,
                "trace_id": null,
                "errors": [],
                "business_errors": [],
                "sqls": [],
                "build_trees": [],
                "context": {},
                "summary": {
                    "total_cost_ms": 0,
                    "build_tree_total_ms": 0,
                    "slow_sql_count": 0,
                    "db_cost_ms": 0,
                    "redis_count": 0,
                    "redis_ms": 0,
                    "error_count": 0,
                    "web_cost_ms": 0,
                    "rpc_cost_ms": 0
                }
            })
        );
    }

    #[test]
    fn analyze_tolerates_non_object_and_missing_fields() {
        let records = vec![Value::String("not-an-object".into()), json!({})];
        let analysis = analyze_logs(&records, None);
        assert_eq!(analysis.total, 2);
        assert_eq!(analysis.summary, Summary::default());
    }

    #[test]
    fn extract_trace_id_matches_16_to_32_hex() {
        assert_eq!(
            extract_trace_id("trace: BF94DFFC1E3146CE happened").as_deref(),
            Some("BF94DFFC1E3146CE")
        );
        assert_eq!(extract_trace_id("too-short abc123"), None);
        assert_eq!(
            extract_trace_id("33 chars aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            None
        );
    }
}
