//! 鉴权管道 Mock HTTP 测试：SSO 重定向、Cookie 作用域/合并、令牌复用与脱敏。

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cosmic_common::auth::{AuthOptions, AuthSession};
use cosmic_common::config::EffectiveEnvironment;
use tempfile::TempDir;

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl RecordedRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).expect("request body json")
    }
}

struct MockResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl MockResponse {
    fn json(status: u16, value: serde_json::Value) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: serde_json::to_vec(&value).expect("json body"),
        }
    }

    fn redirect(status: u16, location: &str) -> Self {
        Self {
            status,
            headers: vec![("Location".to_string(), location.to_string())],
            body: Vec::new(),
        }
    }
}

struct MockServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    handle: Option<JoinHandle<()>>,
}

impl MockServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(&RecordedRequest) -> MockResponse + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock listener");
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let addr = listener.local_addr().expect("mock addr");
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop_thread = Arc::clone(&stop);
        let requests_thread = Arc::clone(&requests);
        let handle = thread::spawn(move || {
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let Some(request) = read_request(&stream) else {
                            continue;
                        };
                        requests_thread
                            .lock()
                            .expect("request lock")
                            .push(request.clone());
                        let response = handler(&request);
                        let _ = write_response(stream, response);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            stop,
            requests,
            handle: Some(handle),
        }
    }

    fn domain(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.domain(), path)
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().expect("request lock").clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_request(stream: &TcpStream) -> Option<RecordedRequest> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).ok()? == 0 {
        return None;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let length = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; length];
    if length > 0 {
        reader.read_exact(&mut body).ok()?;
    }
    Some(RecordedRequest {
        method,
        path,
        headers,
        body,
    })
}

fn write_response(mut stream: TcpStream, response: MockResponse) -> std::io::Result<()> {
    let reason = match response.status {
        200 => "OK",
        302 => "Found",
        401 => "Unauthorized",
        403 => "Forbidden",
        _ => "Status",
    };
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        response.status,
        reason,
        response.body.len()
    );
    if !response
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
    {
        head.push_str("Content-Type: application/json\r\n");
    }
    for (name, value) in &response.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(&response.body)?;
    stream.flush()
}

fn isolate_proxy_env() {
    // 测试只访问 127.0.0.1，显式关闭系统代理继承。
    unsafe {
        std::env::set_var("NO_PROXY", "*");
        std::env::remove_var("HTTP_PROXY");
        std::env::remove_var("HTTPS_PROXY");
        std::env::remove_var("ALL_PROXY");
        std::env::remove_var("http_proxy");
        std::env::remove_var("https_proxy");
        std::env::remove_var("all_proxy");
    }
}

fn environment(server: &MockServer) -> EffectiveEnvironment {
    EffectiveEnvironment {
        id: "sso_test".to_string(),
        name: "SSO Test".to_string(),
        domain: server.domain(),
        tenantid: "tenant-a".to_string(),
        account_id: "acct".to_string(),
        sql_api_url: None,
        lib_dir: None,
        user: "tester".to_string(),
        app_id: "app".to_string(),
        app_secret: "secret".to_string(),
        token_expire_seconds: 3600,
        threads: 1,
        http_timeout_seconds: 5,
        java_path: "java".to_string(),
        cfr_jar: None,
        max_nested_jar_depth: 2,
        monitor_user: None,
        monitor_password: None,
        proxy: None,
        cacert: None,
        session_cookie_ref: None,
        session_required: false,
    }
}

fn options() -> AuthOptions {
    AuthOptions {
        no_persist: true,
        ..Default::default()
    }
}

#[test]
fn sso_redirect_returns_structured_error_without_following() {
    isolate_proxy_env();
    let server = MockServer::start(|_request| {
        MockResponse::redirect(
            302,
            "https://idp.example.com/oauth/authorize?client_id=cosmic&state=abc",
        )
    });
    let tool_dir = TempDir::new().expect("temp dir");
    let auth = AuthSession::with_options(
        &environment(&server),
        options(),
        Some(tool_dir.path().to_path_buf()),
    )
    .expect("auth session");

    let error = auth
        .get(
            &server.url("/ierp/api/form/getFormMetadata.do"),
            &[],
            "metadata.form",
        )
        .err()
        .expect("SSO redirect must fail");
    assert_eq!(error.code, "AUTH_SSO_REDIRECT");
    assert_eq!(error.exit_code, 3);
    let details = error.details.as_ref().expect("error details");
    assert_eq!(details["stage"], "getAppToken");
    assert_eq!(details["idp_host"], "idp.example.com");
    assert!(
        details["redirect_url"]
            .as_str()
            .unwrap_or("")
            .starts_with("https://idp.example.com/oauth/authorize")
    );
    assert!(error.hint.unwrap_or_default().contains("--cookie"));

    let requests = server.requests();
    assert_eq!(requests.len(), 1, "SSO 重定向不得被自动跟随");
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].path, "/api/getAppToken.do");
    assert!(
        requests[0].header("cookie").is_none(),
        "未配置会话 Cookie 时不得发送 Cookie"
    );
}

#[test]
fn session_cookie_is_scoped_merged_and_preserves_authorization() {
    isolate_proxy_env();
    let server = MockServer::start(|request| match request.path.as_str() {
        "/api/getAppToken.do" => MockResponse::json(
            200,
            serde_json::json!({"data": {"app_token": "app-token-1"}}),
        ),
        "/api/login.do" => MockResponse::json(
            200,
            serde_json::json!({"data": {"access_token": "access-token-1"}}),
        ),
        _ => MockResponse::json(200, serde_json::json!({"ok": true})),
    });
    let tool_dir = TempDir::new().expect("temp dir");
    let mut opts = options();
    opts.cookie = Some("SESSIONID=browser-session; EXTRA=from-session".to_string());
    let auth = AuthSession::with_options(
        &environment(&server),
        opts,
        Some(tool_dir.path().to_path_buf()),
    )
    .expect("session");

    let response = auth
        .get(
            &server.url("/ierp/api/form/getFormMetadata.do"),
            &[
                ("Cookie", "EXTRA=from-request; SESSIONID=stale"),
                ("Authorization", "Bearer keep-me"),
            ],
            "metadata.form",
        )
        .expect("metadata get");
    assert_eq!(response.status, 200);

    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    let token_cookie = requests[0]
        .header("cookie")
        .expect("getAppToken carries session cookie");
    assert!(token_cookie.contains("SESSIONID=browser-session"));
    assert!(token_cookie.contains("EXTRA=from-session"));
    assert!(
        requests[0].header("authorization").is_none(),
        "getAppToken 不应凭空携带 Authorization"
    );

    let login_cookie = requests[1].header("cookie").expect("login cookie");
    assert!(login_cookie.contains("SESSIONID=browser-session"));

    let metadata_cookie = requests[2].header("cookie").expect("metadata cookie");
    assert!(metadata_cookie.contains("EXTRA=from-session"));
    assert!(metadata_cookie.contains("SESSIONID=browser-session"));
    assert!(metadata_cookie.contains("KERPSESSIONIDtenant-a=access-token-1"));
    assert!(!metadata_cookie.contains("SESSIONID=stale"));
    assert_eq!(requests[2].header("authorization"), Some("Bearer keep-me"));
}

#[test]
fn external_app_token_skips_get_app_token() {
    isolate_proxy_env();
    let server = MockServer::start(|request| match request.path.as_str() {
        "/api/login.do" => {
            assert_eq!(request.json()["apptoken"], "external-app-token");
            MockResponse::json(
                200,
                serde_json::json!({"data": {"access_token": "access-token-2"}}),
            )
        }
        _ => MockResponse::json(200, serde_json::json!({"ok": true})),
    });
    let tool_dir = TempDir::new().expect("temp dir");
    let mut env = environment(&server);
    env.app_id.clear();
    env.app_secret.clear();
    env.user.clear();
    let mut opts = options();
    opts.app_token = Some("external-app-token".to_string());
    opts.cookie = Some("SESSIONID=browser-session".to_string());
    let auth = AuthSession::with_options(&env, opts, Some(tool_dir.path().to_path_buf()))
        .expect("session");

    let response = auth
        .get(&server.url("/ierp/api/metadata.do"), &[], "metadata.form")
        .expect("metadata");
    assert_eq!(response.status, 200);
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].path, "/api/login.do");
    assert_eq!(requests[1].path, "/ierp/api/metadata.do");
    assert!(
        requests
            .iter()
            .all(|request| request.path != "/api/getAppToken.do")
    );
    let cookie = requests[0].header("cookie").expect("login cookie");
    assert!(cookie.contains("SESSIONID=browser-session"));
}

#[test]
fn external_access_token_requires_confirmation_and_skips_login() {
    isolate_proxy_env();
    let server =
        MockServer::start(|_request| MockResponse::json(200, serde_json::json!({"ok": true})));
    let tool_dir = TempDir::new().expect("temp dir");
    let mut env = environment(&server);
    env.user.clear();
    env.app_id.clear();
    env.app_secret.clear();
    env.account_id.clear();
    env.session_required = true;

    let mut unconfirmed = options();
    unconfirmed.access_token = Some("external-access-token".to_string());
    let error = AuthSession::with_options(&env, unconfirmed, Some(tool_dir.path().to_path_buf()))
        .err()
        .expect("unconfirmed access token must be rejected");
    assert_eq!(error.code, "INVALID_ARGUMENT");
    assert!(server.requests().is_empty());

    let mut confirmed = options();
    confirmed.access_token = Some("external-access-token".to_string());
    confirmed.access_token_confirmed = true;
    confirmed.cookie = Some("SESSIONID=browser-session".to_string());
    let auth = AuthSession::with_options(&env, confirmed, Some(tool_dir.path().to_path_buf()))
        .expect("session");
    let response = auth
        .get(&server.url("/ierp/api/metadata.do"), &[], "metadata.form")
        .expect("metadata");
    assert_eq!(response.status, 200);
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/ierp/api/metadata.do");
    let cookie = requests[0].header("cookie").expect("cookie");
    assert!(cookie.contains("KERPSESSIONIDtenant-a=external-access-token"));
    assert!(cookie.contains("SESSIONID=browser-session"));
}

#[test]
fn expired_session_cookie_returns_auth_session_expired() {
    isolate_proxy_env();
    let server = MockServer::start(|_request| {
        MockResponse::json(401, serde_json::json!({"message": "session expired"}))
    });
    let tool_dir = TempDir::new().expect("temp dir");
    let mut opts = options();
    opts.cookie = Some("SESSIONID=very-secret-cookie-value".to_string());
    let auth = AuthSession::with_options(
        &environment(&server),
        opts,
        Some(tool_dir.path().to_path_buf()),
    )
    .expect("session");

    let error = auth
        .get(&server.url("/ierp/api/metadata.do"), &[], "metadata.form")
        .err()
        .expect("401 must fail");
    assert_eq!(error.code, "AUTH_SESSION_EXPIRED");
    assert_eq!(error.exit_code, 3);

    let serialized = serde_json::to_string(&auth.describe()).expect("describe json");
    let trace = auth.trace().join("\n");
    assert!(!serialized.contains("very-secret-cookie-value"));
    assert!(!trace.contains("very-secret-cookie-value"));
}

#[test]
fn external_app_token_rejected_returns_token_expired() {
    isolate_proxy_env();
    let server = MockServer::start(|_request| {
        MockResponse::json(403, serde_json::json!({"message": "token expired"}))
    });
    let tool_dir = TempDir::new().expect("temp dir");
    let mut opts = options();
    opts.app_token = Some("external-app-token".to_string());
    opts.cookie = Some("SESSIONID=browser-session".to_string());
    let auth = AuthSession::with_options(
        &environment(&server),
        opts,
        Some(tool_dir.path().to_path_buf()),
    )
    .expect("session");

    let error = auth
        .get(&server.url("/ierp/api/metadata.do"), &[], "metadata.form")
        .err()
        .expect("403 with external app token must fail");
    assert_eq!(error.code, "AUTH_TOKEN_EXPIRED");
    assert_eq!(error.exit_code, 3);
    assert!(error.hint.unwrap_or_default().contains("--app-token"));
}
