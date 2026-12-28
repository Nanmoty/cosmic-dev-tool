//! Cookie 头解析、同源合并与脱敏工具。

use std::collections::BTreeMap;

use crate::error::CosmicError;

/// 解析 `name=value; name2=value2` 形式的 Cookie 头。
///
/// - 含 CR/LF 的输入直接拒绝（防止请求头注入）；
/// - 空片段被忽略；缺少 `=` 或名称为空的片段被拒绝。
pub fn parse_cookie_header(raw: &str) -> Result<BTreeMap<String, String>, CosmicError> {
    if raw.contains(['\r', '\n']) {
        return Err(CosmicError::new(
            "AUTH_INVALID_COOKIE",
            "Cookie 含 CR/LF，无法作为请求头发送",
        ));
    }
    let mut cookies = BTreeMap::new();
    for segment in raw.split(';') {
        let segment = segment.trim();
        if segment.is_empty() {
            continue;
        }
        let Some((name, value)) = segment.split_once('=') else {
            return Err(CosmicError::new(
                "AUTH_INVALID_COOKIE",
                format!("Cookie 片段缺少 '='：{segment}"),
            )
            .with_hint("Cookie 必须为 `name=value; name2=value2` 形式。"));
        };
        let name = name.trim();
        if name.is_empty() {
            return Err(CosmicError::new(
                "AUTH_INVALID_COOKIE",
                "Cookie 名称不能为空",
            ));
        }
        cookies.insert(name.to_string(), value.trim().to_string());
    }
    Ok(cookies)
}

/// 将 Cookie 集合序列化为 `Cookie` 请求头值。
pub fn cookie_header(cookies: &BTreeMap<String, String>) -> String {
    cookies
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// 合并多个 Cookie 头值：后者同名覆盖，其余保留。
///
/// 返回值保持稳定顺序（按名称排序）。
pub fn merge_cookie_headers(layers: &[&str]) -> Result<String, CosmicError> {
    let mut merged = BTreeMap::new();
    for layer in layers {
        if layer.trim().is_empty() {
            continue;
        }
        for (name, value) in parse_cookie_header(layer)? {
            merged.insert(name, value);
        }
    }
    Ok(cookie_header(&merged))
}

/// 脱敏 Cookie 头：保留名称，值统一替换为 `***`。
pub fn redact_cookie_header(raw: &str) -> String {
    let mut parts = Vec::new();
    for segment in raw.split(';') {
        let segment = segment.trim();
        if segment.is_empty() {
            continue;
        }
        let name = segment
            .split_once('=')
            .map(|(name, _)| name.trim())
            .unwrap_or(segment);
        if !name.is_empty() {
            parts.push(format!("{name}=***"));
        }
    }
    parts.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_overrides_same_name_and_keeps_others() {
        let merged = merge_cookie_headers(&[
            "a=1; KERPSESSIONIDdemo=old; b=2",
            "KERPSESSIONIDdemo=new",
            "b=3; c=4",
        ])
        .expect("merge");
        assert!(merged.contains("KERPSESSIONIDdemo=new"));
        assert!(merged.contains("a=1"));
        assert!(merged.contains("b=3"));
        assert!(merged.contains("c=4"));
        assert!(!merged.contains("old"));
    }

    #[test]
    fn parse_rejects_crlf_and_missing_equals() {
        assert_eq!(
            parse_cookie_header("a=1\r\nX: y").expect_err("crlf").code,
            "AUTH_INVALID_COOKIE"
        );
        assert_eq!(
            parse_cookie_header("broken").expect_err("no equals").code,
            "AUTH_INVALID_COOKIE"
        );
        assert_eq!(
            parse_cookie_header("=v").expect_err("empty name").code,
            "AUTH_INVALID_COOKIE"
        );
        let parsed = parse_cookie_header(" a = 1 ; ; b=2 ").expect("ok");
        assert_eq!(parsed["a"], "1");
        assert_eq!(parsed["b"], "2");
    }

    #[test]
    fn redact_hides_cookie_values() {
        let redacted = redact_cookie_header("KERPSESSIONIDdemo=secret123; monitor=abc");
        assert_eq!(redacted, "KERPSESSIONIDdemo=***; monitor=***");
        assert!(!redacted.contains("secret123"));
    }
}
