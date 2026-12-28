//! HTTP 客户端封装：固定 UA、禁自动重定向、统一超时与错误映射。

use std::time::Duration;

use reqwest::blocking::{Client, RequestBuilder};
use reqwest::header::CONTENT_TYPE;
pub use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::Value;

use crate::error::{CosmicError, excerpt_bytes};
use crate::fsutil::strip_utf8_bom;
use crate::paths;

/// HTTP 客户端可选配置：代理与自定义 CA 证书。
///
/// 故意不实现 `Debug`，避免代理 URL 中的凭据被打印。
#[derive(Clone, Default)]
pub struct HttpOptions {
    /// 显式代理地址（`--proxy` / `COSMIC_PROXY` / 配置 `proxy`）。
    pub proxy: Option<String>,
    /// 自定义 CA 证书文件（PEM，`--cacert` / `COSMIC_CACERT` / 配置 `cacert`）。
    pub cacert: Option<std::path::PathBuf>,
}

impl HttpOptions {
    /// 解析最终生效的代理与 CA 配置（显式参数优先于环境变量）。
    pub fn resolve(
        proxy: Option<String>,
        cacert: Option<std::path::PathBuf>,
    ) -> Result<Self, CosmicError> {
        let proxy = proxy
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .or_else(|| paths::non_empty_env("COSMIC_PROXY"));
        let cacert =
            cacert.or_else(|| paths::non_empty_env("COSMIC_CACERT").map(std::path::PathBuf::from));
        if let Some(raw) = &proxy {
            let url = reqwest::Url::parse(raw).map_err(|err| {
                CosmicError::new("CONFIG_INVALID_PROXY", format!("代理地址非法：{err}"))
                    .with_hint("代理地址需为完整 URL，例如 http://127.0.0.1:8080。")
            })?;
            if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
                return Err(CosmicError::new(
                    "CONFIG_INVALID_PROXY",
                    "代理地址必须是 http/https URL 且包含主机名",
                )
                .with_hint("例如 --proxy http://127.0.0.1:8080。"));
            }
        }
        Ok(Self { proxy, cacert })
    }
}

/// 固定 User-Agent。
pub const USER_AGENT: &str = concat!("cosmic-dev-tool/", env!("CARGO_PKG_VERSION"));

/// 轻量 HTTP 响应。
pub struct HttpResponse {
    /// 状态码。
    pub status: u16,
    /// 响应头。
    pub headers: HeaderMap,
    /// 原始响应字节。
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// 读取响应头（大小写不敏感）。
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    /// 响应正文（UTF-8 宽松解码，去 BOM）。
    pub fn text(&self) -> String {
        let bytes = strip_utf8_bom(&self.body);
        String::from_utf8_lossy(bytes).into_owned()
    }

    /// Body 前若干字符，用于错误详情。
    pub fn excerpt(&self, max_chars: usize) -> String {
        excerpt_bytes(&self.body, max_chars)
    }

    /// 要求 HTTP 2xx，否则映射为统一 HTTP 错误。
    pub fn ensure_success(&self, endpoint: &str) -> Result<(), CosmicError> {
        if (200..300).contains(&self.status) {
            Ok(())
        } else {
            Err(CosmicError::from_http_status(
                self.status,
                endpoint,
                &self.excerpt(500),
            ))
        }
    }
}

/// 基于 reqwest blocking 的客户端。
pub struct HttpClient {
    client: Client,
}

impl HttpClient {
    /// 创建客户端；禁用自动重定向，以便显式处理 302 鉴权失效。
    pub fn new(timeout_seconds: u64) -> Result<Self, CosmicError> {
        Self::with_options(timeout_seconds, &HttpOptions::default())
    }

    /// 创建客户端：支持代理（遵循 NO_PROXY）与自定义 CA 证书。
    pub fn with_options(timeout_seconds: u64, options: &HttpOptions) -> Result<Self, CosmicError> {
        let mut builder = Client::builder()
            .timeout(Duration::from_secs(timeout_seconds))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(USER_AGENT);
        if let Some(raw) = &options.proxy {
            let proxy = reqwest::Proxy::all(raw).map_err(|err| {
                CosmicError::new("CONFIG_INVALID_PROXY", format!("代理地址不可用：{err}"))
            })?;
            builder = builder.proxy(proxy.no_proxy(reqwest::NoProxy::from_env()));
        }
        if let Some(path) = &options.cacert {
            let bytes = std::fs::read(path).map_err(|err| {
                CosmicError::new(
                    "CONFIG_INVALID_CACERT",
                    format!("读取 CA 证书失败 {}：{err}", path.display()),
                )
                .with_details(serde_json::json!({ "path": path.display().to_string() }))
                .with_hint("--cacert 需指向 PEM 格式的 CA 证书文件。")
            })?;
            let certificate = reqwest::Certificate::from_pem(&bytes).map_err(|err| {
                CosmicError::new(
                    "CONFIG_INVALID_CACERT",
                    format!("解析 CA 证书失败 {}：{err}", path.display()),
                )
                .with_details(serde_json::json!({ "path": path.display().to_string() }))
                .with_hint("--cacert 需指向 PEM 格式的 CA 证书文件。")
            })?;
            builder = builder.add_root_certificate(certificate);
        }
        let client = builder.build().map_err(|err| {
            CosmicError::internal(format!("初始化 HTTP 客户端失败：{err}"))
                .with_hint("检查系统证书库与代理设置。")
        })?;
        Ok(Self { client })
    }

    /// GET 请求。
    pub fn get(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        endpoint: &str,
    ) -> Result<HttpResponse, CosmicError> {
        let request = apply_headers(self.client.get(url), headers, endpoint)?;
        self.execute(request, endpoint)
    }

    /// POST JSON 请求。
    pub fn post_json(
        &self,
        url: &str,
        body: &Value,
        headers: &[(&str, &str)],
        endpoint: &str,
    ) -> Result<HttpResponse, CosmicError> {
        let request = self.client.post(url).json(body);
        let request = apply_headers(request, headers, endpoint)?;
        self.execute(request, endpoint)
    }

    /// POST `application/x-www-form-urlencoded` 请求。
    pub fn post_form(
        &self,
        url: &str,
        form: &[(&str, &str)],
        headers: &[(&str, &str)],
        endpoint: &str,
    ) -> Result<HttpResponse, CosmicError> {
        let mut body = String::new();
        for (index, (name, value)) in form.iter().enumerate() {
            if index > 0 {
                body.push('&');
            }
            body.push_str(&form_encode(name));
            body.push('=');
            body.push_str(&form_encode(value));
        }
        let request = self
            .client
            .post(url)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(body);
        let request = apply_headers(request, headers, endpoint)?;
        self.execute(request, endpoint)
    }

    fn execute(
        &self,
        request: RequestBuilder,
        endpoint: &str,
    ) -> Result<HttpResponse, CosmicError> {
        let response = request
            .send()
            .map_err(|err| CosmicError::from_reqwest(&err, endpoint))?;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let body = response
            .bytes()
            .map_err(|err| CosmicError::from_reqwest(&err, endpoint))?
            .to_vec();
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}

/// 拼接 `domain + path` 并附加查询参数，返回完整 URL。
pub fn build_url(domain: &str, path: &str, pairs: &[(&str, &str)]) -> Result<String, CosmicError> {
    let base = format!("{}{}", domain.trim_end_matches('/'), path);
    let mut url = reqwest::Url::parse(&base).map_err(|err| {
        CosmicError::new("CONFIG_INVALID_DOMAIN", format!("无法构造端点 URL：{err}"))
            .with_details(serde_json::json!({ "domain": domain, "path": path }))
    })?;
    if !pairs.is_empty() {
        let mut query = url.query_pairs_mut();
        for (name, value) in pairs {
            query.append_pair(name, value);
        }
    }
    Ok(url.to_string())
}

fn form_encode(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            b' ' => out.push('+'),
            other => {
                out.push('%');
                out.push(HEX[(other >> 4) as usize] as char);
                out.push(HEX[(other & 0x0f) as usize] as char);
            }
        }
    }
    out
}

fn apply_headers(
    mut request: RequestBuilder,
    headers: &[(&str, &str)],
    endpoint: &str,
) -> Result<RequestBuilder, CosmicError> {
    for (name, value) in headers {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|err| {
            CosmicError::internal(format!("非法请求头名 {name}：{err} endpoint={endpoint}"))
        })?;
        let value = HeaderValue::from_str(value).map_err(|err| {
            CosmicError::internal(format!("非法请求头值 {name}：{err} endpoint={endpoint}"))
        })?;
        request = request.header(name, value);
    }
    Ok(request)
}
