//! Monitor Eye 集成测试：本地 Mock 服务的认证、会话、查询与 CLI 输出协议。

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use assert_cmd::Command;
use assert_cmd::assert::Assert;
use serde_json::{Value, json};
use tempfile::TempDir;

const CONFIG: &str = r#"{
  "user": "tester",
  "appId": "demo_app",
  "appSecret": "fake-secret",
  "defaultEnv": "demo_uat"
}"#;

/// 仅用于本地 Mock 登录的 1024 位 RSA 公钥（SPKI DER Base64）。
const TEST_PUBLIC_KEY_B64: &str = "MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDaM09ztpboaIbsE5XQgg7BI7voW+eSZDAf4w6pa6XsRXJQg8QKCpwdtJSI+0b9vu2ndDf6EyyNXA+5hvpH0L9bJy7JWXr+5vyWTzGLnpXOugru47UjIqbsrgxXJ4OeL87T6rHFKnNkuwKZyZRtS0TsG22STU70ZnthKZS/QTO47QIDAQAB";

const MONITOR_PASSWORD: &str = "unit-test-monitor-pass";

fn cosmic(home: &Path) -> Command {
    let mut cmd = Command::cargo_bin("cosmic-dev-tool").expect("binary cosmic-dev-tool");
    cmd.env("COSMIC_HOME", home)
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("ALL_PROXY")
        .env_remove("http_proxy")
        .env_remove("https_proxy")
        .env_remove("all_proxy")
        .env_remove("COSMIC_CONFIG")
        .env_remove("COSMIC_ENV")
        .env_remove("COSMIC_WORKSPACE")
        .env_remove("COSMIC_LOG_LEVEL");
    cmd
}

fn stdout_json(assert: &Assert) -> Value {
    serde_json::from_slice(&assert.get_output().stdout).expect("stdout 是单个 JSON")
}

fn write_home(home: &Path, environments: &str) {
    let dir = home.join("config");
    fs::create_dir_all(&dir).expect("config dir");
    fs::write(dir.join("config.json"), CONFIG).expect("config.json");
    fs::write(dir.join("environments.json"), environments).expect("environments.json");
}

fn monitor_environments(server: &MockServer) -> String {
    format!(
        r#"[{{
          "id": "demo_uat",
          "name": "Monitor 测试环境",
          "domain": "{}",
          "tenantid": "demo-ierp",
          "accountId": "acct",
          "monitor_user": "admin",
          "monitor_password": "{}"
        }}]"#,
        server.domain(),
        MONITOR_PASSWORD
    )
}

fn monitor_home(server: &MockServer) -> TempDir {
    let home = TempDir::new().expect("temp home");
    write_home(home.path(), &monitor_environments(server));
    home
}

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    path: String,
    query: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl RecordedRequest {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("request body json")
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    fn cookies(&self) -> BTreeMap<String, String> {
        let mut cookies = BTreeMap::new();
        let Some(raw) = self.header("cookie") else {
            return cookies;
        };
        for item in raw.split(';') {
            if let Some((name, value)) = item.trim().split_once('=') {
                cookies.insert(name.trim().to_string(), value.trim().to_string());
            }
        }
        cookies
    }

    fn path_ends_with(&self, suffix: &str) -> bool {
        self.path.ends_with(suffix)
    }
}

struct MockResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl MockResponse {
    fn json(status: u16, value: Value) -> Self {
        Self::json_with_headers(status, value, Vec::new())
    }

    fn json_with_headers(status: u16, value: Value, headers: Vec<(&str, &str)>) -> Self {
        Self {
            status,
            headers: headers
                .into_iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
            body: serde_json::to_vec(&value).expect("json response"),
        }
    }

    fn text(status: u16, text: &str) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_string(), "text/plain".to_string())],
            body: text.as_bytes().to_vec(),
        }
    }
}

struct MockServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

impl MockServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(&[RecordedRequest], &RecordedRequest) -> MockResponse + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock listener");
        let addr = listener.local_addr().expect("mock addr");
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop_thread = Arc::clone(&stop);
        let requests_thread = Arc::clone(&requests);
        let handle = thread::spawn(move || {
            for incoming in listener.incoming() {
                if stop_thread.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = incoming else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let Ok(request) = read_request(&stream) else {
                    continue;
                };
                let response = {
                    let mut history = requests_thread.lock().expect("history lock");
                    let response = handler(&history, &request);
                    history.push(request);
                    response
                };
                let _ = write_response(stream, response);
            }
        });
        Self {
            addr,
            stop,
            handle: Some(handle),
            requests,
        }
    }

    fn domain(&self) -> String {
        format!("http://{}/ierp", self.addr)
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().expect("history lock").clone()
    }

    fn request_count(&self, suffix: &str) -> usize {
        self.requests
            .lock()
            .expect("history lock")
            .iter()
            .filter(|request| request.path_ends_with(suffix))
            .count()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_request(stream: &TcpStream) -> std::io::Result<RecordedRequest> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "empty request",
        ));
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("").to_string();
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path.to_string(), query.to_string()),
        None => (target, String::new()),
    };
    let mut headers = BTreeMap::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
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
    let content_length = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0_u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body)?;
    }
    Ok(RecordedRequest {
        method,
        path,
        query,
        headers,
        body,
    })
}

fn write_response(mut stream: TcpStream, response: MockResponse) -> std::io::Result<()> {
    let reason = match response.status {
        200 => "OK",
        202 => "Accepted",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "Response",
    };
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        response.status,
        reason,
        response.body.len()
    );
    let has_content_type = response
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("content-type"));
    if !has_content_type {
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

fn standard_login_response(history: &[RecordedRequest], request: &RecordedRequest) -> MockResponse {
    if request.path_ends_with("/verifyCode") {
        let calls = history
            .iter()
            .filter(|item| item.path_ends_with("/verifyCode"))
            .count();
        return MockResponse::json_with_headers(
            200,
            json!({
                "code": 0,
                "data": {
                    "enable": false,
                    "code": "",
                    "loginId": format!("lid-{}", calls + 1)
                }
            }),
            vec![("Set-Cookie", "verifyCode=stale; Path=/")],
        );
    }
    if request.path_ends_with("/getPublicKey") {
        return MockResponse::json(202, json!({ "publicKey": TEST_PUBLIC_KEY_B64 }));
    }
    if request.path_ends_with("/login") {
        let calls = history
            .iter()
            .filter(|item| item.path_ends_with("/login"))
            .count();
        let number = calls + 1;
        return MockResponse::json_with_headers(
            200,
            json!({ "code": 0, "message": "ok" }),
            vec![
                ("monitor-csrf-token", &format!("csrf-{number}")),
                (
                    "Set-Cookie",
                    &format!("KERPSESSIONID=sess-{number}; Path=/"),
                ),
            ],
        );
    }
    MockResponse::json(404, json!({ "code": 404, "message": "not found" }))
}

#[test]
fn login_reuses_cached_session_and_status_logout() {
    let server = MockServer::start(|history, request| {
        if request.path_ends_with("/user/info") {
            let valid = request.header("monitor-csrf-token") == Some("csrf-1")
                && request.cookies().get("KERPSESSIONID").map(String::as_str) == Some("sess-1");
            return if valid {
                MockResponse::json(200, json!({ "code": 0 }))
            } else {
                MockResponse::json(401, json!({ "code": 401 }))
            };
        }
        standard_login_response(history, request)
    });
    let home = monitor_home(&server);

    let assert = cosmic(home.path())
        .args(["monitor", "login", "--verbose"])
        .assert()
        .code(0);
    let json = stdout_json(&assert);
    assert_eq!(json["success"], Value::Bool(true), "{json}");
    assert_eq!(json["execution"]["command"], "monitor.login");
    assert_eq!(json["execution"]["env"], "demo_uat");
    assert_eq!(json["data"]["sessionReused"], Value::Bool(false));
    assert_eq!(json["data"]["sessionCached"], Value::Bool(true));
    assert_eq!(
        json["data"]["monitorUrl"],
        format!("{}/monitor/eye", server.domain())
    );
    assert_eq!(json["data"]["username"], "admin");
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
    assert!(!stdout.contains(MONITOR_PASSWORD));
    assert!(!stdout.contains("csrf-1"));
    assert!(!stdout.contains("sess-1"));

    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].method, "POST");
    assert!(requests[0].path_ends_with("/verifyCode"));
    assert_eq!(requests[1].method, "GET");
    assert!(requests[1].path_ends_with("/getPublicKey"));
    assert_eq!(requests[1].query, "userName=admin");
    let login = &requests[2];
    assert_eq!(login.method, "POST");
    assert!(login.path_ends_with("/login"));
    let body = login.json();
    assert_eq!(body["username"], "admin");
    assert_eq!(body["key"], "");
    assert_eq!(body["loginId"], "lid-1");
    let ciphertext = body["password"].as_str().expect("encrypted password");
    assert!(!ciphertext.is_empty());
    assert_ne!(ciphertext, MONITOR_PASSWORD);
    assert!(!login.cookies().contains_key("verifyCode"));

    let log = fs::read_to_string(home.path().join("logs/cosmic.log")).unwrap_or_default();
    assert!(!log.contains(MONITOR_PASSWORD));
    assert!(!log.contains("csrf-1"));
    assert!(!log.contains("sess-1"));
    assert!(!log.contains(ciphertext));

    let assert = cosmic(home.path())
        .args(["monitor", "login"])
        .assert()
        .code(0);
    let json = stdout_json(&assert);
    assert_eq!(json["data"]["sessionReused"], Value::Bool(true));
    assert_eq!(json["data"]["sessionCached"], Value::Bool(true));
    assert_eq!(server.request_count("/verifyCode"), 1);

    let assert = cosmic(home.path())
        .args(["monitor", "status"])
        .assert()
        .code(0);
    let json = stdout_json(&assert);
    assert_eq!(json["execution"]["command"], "monitor.status");
    assert_eq!(json["data"]["cached"], Value::Bool(true));
    assert_eq!(json["data"]["expired"], Value::Bool(false));
    assert_eq!(json["data"]["valid"], Value::Bool(true));

    let assert = cosmic(home.path())
        .args(["monitor", "logout"])
        .assert()
        .code(0);
    let json = stdout_json(&assert);
    assert_eq!(json["execution"]["command"], "monitor.logout");
    assert_eq!(json["data"]["cleared"], Value::Bool(true));
    let assert = cosmic(home.path())
        .args(["monitor", "logout"])
        .assert()
        .code(0);
    assert_eq!(stdout_json(&assert)["data"]["cleared"], Value::Bool(false));
    let assert = cosmic(home.path())
        .args(["monitor", "status"])
        .assert()
        .code(0);
    let json = stdout_json(&assert);
    assert_eq!(json["data"]["cached"], Value::Bool(false));
    assert_eq!(json["data"]["expired"], Value::Bool(false));
    assert_eq!(json["data"]["valid"], Value::Bool(false));
    assert_eq!(server.request_count("/verifyCode"), 1);
}

#[test]
fn captcha_required_then_manual_captcha_flow() {
    let server = MockServer::start(|history, request| {
        if request.path_ends_with("/verifyCode") {
            let calls = history
                .iter()
                .filter(|item| item.path_ends_with("/verifyCode"))
                .count();
            let login_id = if calls == 0 { "L-42" } else { "L-43" };
            return MockResponse::json_with_headers(
                200,
                json!({
                    "code": 0,
                    "data": {
                        "enable": true,
                        "code": "data:image/jpeg;base64,ZmFrZS1pbWFnZS1ieXRlcw==",
                        "loginId": login_id
                    }
                }),
                vec![("Set-Cookie", "verifyCode=stale; Path=/")],
            );
        }
        standard_login_response(history, request)
    });
    let home = monitor_home(&server);
    let image_path = home.path().join("captcha.jpg");

    let assert = cosmic(home.path())
        .args(["monitor", "login", "--captcha-image"])
        .arg(&image_path)
        .assert()
        .code(3);
    let json = stdout_json(&assert);
    assert_eq!(json["success"], Value::Bool(false));
    assert_eq!(json["data"], json!({}));
    assert_eq!(
        json["error"]["code"],
        Value::String("MONITOR_CAPTCHA_REQUIRED".into())
    );
    assert_eq!(
        json["error"]["details"]["captchaRequired"],
        Value::Bool(true)
    );
    assert_eq!(json["error"]["details"]["loginId"], "L-42");
    assert_eq!(
        json["error"]["details"]["captchaImage"],
        image_path.display().to_string()
    );
    assert!(
        json["error"]["hint"]
            .as_str()
            .expect("hint")
            .contains("--captcha")
    );
    assert_eq!(
        fs::read(&image_path).expect("captcha image"),
        b"fake-image-bytes"
    );
    assert_eq!(server.request_count("/login"), 0);

    let assert = cosmic(home.path())
        .args([
            "monitor",
            "login",
            "--captcha",
            "WXYZ",
            "--login-id",
            "L-42",
        ])
        .assert()
        .code(0);
    let json = stdout_json(&assert);
    assert_eq!(json["success"], Value::Bool(true), "{json}");
    assert_eq!(json["data"]["sessionReused"], Value::Bool(false));
    let requests = server.requests();
    let login = requests
        .iter()
        .find(|request| request.path_ends_with("/login"))
        .expect("login request");
    let body = login.json();
    assert_eq!(body["loginId"], "L-42");
    assert_eq!(body["key"], "");
    assert_eq!(
        login.cookies().get("verifyCode").map(String::as_str),
        Some("WXYZ")
    );
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
    assert!(!stdout.contains("WXYZ"));
    assert!(!stdout.contains(MONITOR_PASSWORD));
}

#[test]
fn login_failures_map_to_expected_categories() {
    let server = MockServer::start(|history, request| {
        if request.path_ends_with("/login") {
            return MockResponse::json(
                200,
                json!({
                    "code": 1,
                    "message": "User does not exist or password is incorrect"
                }),
            );
        }
        standard_login_response(history, request)
    });
    let home = monitor_home(&server);
    let assert = cosmic(home.path())
        .args(["monitor", "login"])
        .assert()
        .code(3);
    let json = stdout_json(&assert);
    assert_eq!(json["error"]["code"], "MONITOR_AUTH_FAILED");
    assert_eq!(json["error"]["details"]["stage"], "login");
    assert_eq!(json["error"]["details"]["apiCode"], 1);
    assert!(
        json["error"]["message"]
            .as_str()
            .expect("message")
            .contains("用户名或密码错误")
    );
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
    assert!(!stdout.contains(MONITOR_PASSWORD));
    assert!(!stdout.contains("csrf-1"));

    let server = MockServer::start(|history, request| {
        if request.path_ends_with("/login") {
            return MockResponse::json(200, json!({ "code": 0, "message": "ok" }));
        }
        standard_login_response(history, request)
    });
    let home = monitor_home(&server);
    let assert = cosmic(home.path())
        .args(["monitor", "login"])
        .assert()
        .code(3);
    let json = stdout_json(&assert);
    assert_eq!(json["error"]["code"], "MONITOR_AUTH_FAILED");
    assert_eq!(json["error"]["details"]["reason"], "missing_csrf");

    let server = MockServer::start(|_history, request| {
        if request.path_ends_with("/verifyCode") {
            return MockResponse::text(200, "<html>not json</html>");
        }
        MockResponse::json(404, json!({}))
    });
    let home = monitor_home(&server);
    let assert = cosmic(home.path())
        .args(["monitor", "login"])
        .assert()
        .code(5);
    let json = stdout_json(&assert);
    assert_eq!(json["error"]["code"], "MONITOR_RESPONSE_INVALID");
    assert_eq!(json["error"]["details"]["stage"], "verifyCode");
    assert_eq!(json["error"]["details"]["reason"], "non_json");
}

#[test]
fn get_public_key_plain_text_falls_back_to_form_post() {
    let server = MockServer::start(|history, request| {
        if request.path_ends_with("/getPublicKey") && request.method == "GET" {
            return MockResponse::text(200, "public key returned as plain text");
        }
        if request.path_ends_with("/getPublicKey") && request.method == "POST" {
            return MockResponse::json(
                200,
                json!({ "data": { "publicKey": TEST_PUBLIC_KEY_B64 } }),
            );
        }
        standard_login_response(history, request)
    });
    let home = monitor_home(&server);
    let assert = cosmic(home.path())
        .args(["monitor", "login"])
        .assert()
        .code(0);
    assert_eq!(stdout_json(&assert)["success"], Value::Bool(true));
    let requests = server.requests();
    let fallback = requests
        .iter()
        .find(|request| request.method == "POST" && request.path_ends_with("/getPublicKey"))
        .expect("fallback form post");
    assert_eq!(String::from_utf8_lossy(&fallback.body), "userName=admin");
    assert_eq!(
        fallback.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
}

#[test]
fn query_202_raw_analysis_and_24h_window() {
    let server = MockServer::start(|history, request| {
        if request.path_ends_with("/user/info") {
            return MockResponse::json(200, json!({ "code": 0 }));
        }
        if request.path_ends_with("/logQuery") {
            assert_eq!(request.header("monitor-csrf-token"), Some("csrf-1"));
            assert_eq!(
                request.cookies().get("KERPSESSIONID").map(String::as_str),
                Some("sess-1")
            );
            return MockResponse::json(
                202,
                json!({
                    "code": 0,
                    "extra": "kept-in-raw",
                    "data": [
                        {
                            "level": "ERROR",
                            "className": "kd.bos.db.BaseDB",
                            "methodName": "logSQLCost",
                            "time": "2026-12-24 10:00:00",
                            "cost": 17839,
                            "message": "#cost:17839ms sql@ds1\nSELECT col FROM t_demo WHERE id = 1",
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
                        },
                        {
                            "level": "INFO",
                            "className": "kd.bos.db.BaseDB",
                            "methodName": "logSQLCost",
                            "time": "2026-12-24 10:00:01",
                            "cost": 150,
                            "message": "#cost:150ms sql@ds2\nSELECT 2"
                        }
                    ]
                }),
            );
        }
        standard_login_response(history, request)
    });
    let home = monitor_home(&server);

    let assert = cosmic(home.path())
        .args([
            "monitor",
            "query",
            "--trace-id",
            "bf94dffc1e3146ce",
            "--hours",
            "24",
            "--raw",
            "2",
        ])
        .assert()
        .code(0);
    let json = stdout_json(&assert);
    assert_eq!(json["success"], Value::Bool(true), "{json}");
    assert_eq!(json["execution"]["command"], "monitor.query");
    assert_eq!(json["execution"]["env"], "demo_uat");
    let data = &json["data"];
    assert_eq!(data["env"], "demo_uat");
    assert_eq!(data["traceId"], "bf94dffc1e3146ce");
    assert_eq!(data["keyword"], Value::Null);
    assert_eq!(data["recordCount"], 2);
    assert_eq!(data["serverRecordCount"], 2);
    assert_eq!(data["keywordFallback"], Value::Bool(false));
    assert_eq!(data["sessionReused"], Value::Bool(false));
    assert_eq!(data["sessionRelogged"], Value::Bool(false));
    assert_eq!(data["rawReturned"], 2);
    assert_eq!(data["records"].as_array().expect("raw records").len(), 2);
    assert_eq!(data["analysis"]["total"], 2);
    assert_eq!(data["analysis"]["trace_id"], "bf94dffc1e3146ce");
    assert_eq!(
        data["analysis"]["errors"].as_array().expect("errors").len(),
        1
    );
    assert_eq!(data["analysis"]["summary"]["slow_sql_count"], 2);
    assert_eq!(data["analysis"]["sqls"][0]["cost"], 17839);
    assert_eq!(data["analysis"]["sqls"][0]["datasource"], "ds1");
    assert_eq!(data["analysis"]["context"]["formId"], "demo_form");
    let time_range = &data["timeRange"];
    let start = time_range["start"].as_str().expect("start");
    let end = time_range["end"].as_str().expect("end");
    assert!(start.ends_with(".000Z") && end.ends_with(".000Z"));
    assert!(start < end);

    let requests = server.requests();
    let query = requests
        .iter()
        .find(|request| request.path_ends_with("/logQuery"))
        .expect("logQuery request");
    let body = query.json();
    assert_eq!(body["traceId"], "bf94dffc1e3146ce");
    assert_eq!(body["size"], 5000);
    assert_eq!(body["keyword"], "");
    assert_eq!(body["slowQuery"], false);
    assert_eq!(body["userID"], "");
    assert_eq!(body["accountId"], "");
    assert!(body["time"][0].as_str().expect("start") < body["time"][1].as_str().expect("end"));

    let assert = cosmic(home.path())
        .args([
            "monitor",
            "query",
            "--trace-id",
            "bf94dffc1e3146ce",
            "--start-time",
            "2026-12-24 10:00:00",
        ])
        .assert()
        .code(0);
    let json = stdout_json(&assert);
    assert_eq!(json["data"]["sessionReused"], Value::Bool(true));
    assert_eq!(server.request_count("/verifyCode"), 1);
    let requests = server.requests();
    let last_query = requests
        .iter()
        .rev()
        .find(|request| request.path_ends_with("/logQuery"))
        .expect("second query");
    let body = last_query.json();
    assert_eq!(body["size"], 5000);
    assert_eq!(body["time"][0], "2026-12-24T02:00:00.000Z");
    assert!(body["time"][1].as_str().expect("end").ends_with(".000Z"));
}

#[test]
fn query_keyword_fallback_filters_full_records_locally() {
    let server = MockServer::start(|history, request| {
        if request.path_ends_with("/logQuery") {
            let body = request.json();
            if body["keyword"] == "PkUtil" {
                return MockResponse::json(202, json!({ "code": 0, "data": [] }));
            }
            return MockResponse::json(
                202,
                json!({
                    "code": 0,
                    "data": [
                        { "message": "calling PkUtil.save now", "nested": { "x": 1 } },
                        { "message": "unrelated record" }
                    ]
                }),
            );
        }
        if request.path_ends_with("/user/info") {
            return MockResponse::json(200, json!({ "code": 0 }));
        }
        standard_login_response(history, request)
    });
    let home = monitor_home(&server);

    let assert = cosmic(home.path())
        .args([
            "monitor",
            "query",
            "--trace-id",
            "bf94dffc1e3146ce",
            "--keyword",
            "PkUtil",
            "--hours",
            "24",
            "--raw",
            "1",
        ])
        .assert()
        .code(0);
    let json = stdout_json(&assert);
    let data = &json["data"];
    assert_eq!(data["recordCount"], 1);
    assert_eq!(data["serverRecordCount"], 2);
    assert_eq!(data["keywordFallback"], Value::Bool(true));
    assert_eq!(data["keyword"], "PkUtil");
    assert_eq!(data["rawReturned"], 1);
    assert_eq!(data["records"].as_array().expect("raw").len(), 1);
    assert!(
        data["records"][0]["message"]
            .as_str()
            .expect("message")
            .contains("PkUtil")
    );
    assert_eq!(data["analysis"]["total"], 1);

    let requests = server.requests();
    let queries: Vec<&RecordedRequest> = requests
        .iter()
        .filter(|request| request.path_ends_with("/logQuery"))
        .collect();
    assert_eq!(queries.len(), 2);
    let first = queries[0].json();
    let second = queries[1].json();
    assert_eq!(first["keyword"], "PkUtil");
    assert_eq!(second["keyword"], "");
    assert_eq!(first["traceId"], "bf94dffc1e3146ce");
    assert_eq!(second["traceId"], "bf94dffc1e3146ce");
}

#[test]
fn query_keyword_fallback_failure_is_explicit_error() {
    let server = MockServer::start(|history, request| {
        if request.path_ends_with("/logQuery") {
            let body = request.json();
            if body["keyword"] == "badkw" {
                return MockResponse::json(202, json!({ "code": 0, "data": [] }));
            }
            return MockResponse::json(500, json!({ "code": 500, "message": "boom" }));
        }
        standard_login_response(history, request)
    });
    let home = monitor_home(&server);
    let assert = cosmic(home.path())
        .args([
            "monitor",
            "query",
            "--trace-id",
            "bf94dffc1e3146ce",
            "--keyword",
            "badkw",
        ])
        .assert()
        .code(4);
    let json = stdout_json(&assert);
    assert_eq!(json["success"], Value::Bool(false));
    assert_eq!(
        json["error"]["code"],
        Value::String("MONITOR_KEYWORD_FALLBACK_FAILED".into())
    );
    assert_eq!(json["error"]["details"]["stage"], "keywordFallback");
    assert_eq!(json["error"]["details"]["keyword"], "badkw");
    assert_eq!(
        json["error"]["details"]["causeCode"],
        "MONITOR_QUERY_FAILED"
    );
}

#[test]
fn query_404_falls_back_to_log_query_query() {
    let server = MockServer::start(|history, request| {
        if request.path_ends_with("/logQuery") {
            return MockResponse::json(404, json!({ "code": 404, "message": "not found" }));
        }
        if request.path_ends_with("/logQuery/query") {
            return MockResponse::json(
                202,
                json!({ "code": 0, "data": { "records": [{ "message": "from fallback endpoint" }] } }),
            );
        }
        standard_login_response(history, request)
    });
    let home = monitor_home(&server);
    let assert = cosmic(home.path())
        .args(["monitor", "query", "--trace-id", "bf94dffc1e3146ce"])
        .assert()
        .code(0);
    let json = stdout_json(&assert);
    assert_eq!(json["data"]["recordCount"], 1);
    assert_eq!(json["data"]["analysis"]["total"], 1);
    assert_eq!(server.request_count("/logQuery"), 1);
    assert_eq!(server.request_count("/logQuery/query"), 1);
}

#[test]
fn query_401_relogins_once_and_retries() {
    let server = MockServer::start(|history, request| {
        if request.path_ends_with("/logQuery") {
            let calls = history
                .iter()
                .filter(|item| item.path_ends_with("/logQuery"))
                .count();
            if calls == 0 {
                return MockResponse::json(401, json!({ "code": 401, "message": "expired" }));
            }
            return MockResponse::json(
                202,
                json!({ "code": 0, "data": [{ "message": "ok after relogin" }] }),
            );
        }
        if request.path_ends_with("/user/info") {
            return MockResponse::json(200, json!({ "code": 0 }));
        }
        standard_login_response(history, request)
    });
    let home = monitor_home(&server);
    let assert = cosmic(home.path())
        .args(["monitor", "query", "--trace-id", "bf94dffc1e3146ce"])
        .assert()
        .code(0);
    let json = stdout_json(&assert);
    assert_eq!(json["data"]["sessionRelogged"], Value::Bool(true));
    assert_eq!(json["data"]["recordCount"], 1);
    assert_eq!(server.request_count("/verifyCode"), 2);
    assert_eq!(server.request_count("/login"), 2);
    assert_eq!(server.request_count("/logQuery"), 2);
    let requests = server.requests();
    let queries: Vec<&RecordedRequest> = requests
        .iter()
        .filter(|request| request.path_ends_with("/logQuery"))
        .collect();
    assert_eq!(
        queries[0]
            .cookies()
            .get("KERPSESSIONID")
            .map(String::as_str),
        Some("sess-1")
    );
    assert_eq!(
        queries[1]
            .cookies()
            .get("KERPSESSIONID")
            .map(String::as_str),
        Some("sess-2")
    );
}

#[test]
fn query_business_50009_relogins_once_then_reports_session_expired() {
    let server = MockServer::start(|history, request| {
        if request.path_ends_with("/logQuery") {
            return MockResponse::json(202, json!({ "code": 50009, "message": "invalid token" }));
        }
        standard_login_response(history, request)
    });
    let home = monitor_home(&server);
    let assert = cosmic(home.path())
        .args(["monitor", "query", "--trace-id", "bf94dffc1e3146ce"])
        .assert()
        .code(3);
    let json = stdout_json(&assert);
    assert_eq!(json["error"]["code"], "MONITOR_SESSION_EXPIRED");
    assert_eq!(server.request_count("/verifyCode"), 2);
    assert_eq!(server.request_count("/logQuery"), 2);
}

#[test]
fn query_business_error_and_invalid_response_shapes() {
    let server = MockServer::start(|history, request| {
        if request.path_ends_with("/logQuery") {
            return MockResponse::json(202, json!({ "code": 123, "message": "bad query" }));
        }
        standard_login_response(history, request)
    });
    let home = monitor_home(&server);
    let assert = cosmic(home.path())
        .args(["monitor", "query", "--trace-id", "bf94dffc1e3146ce"])
        .assert()
        .code(4);
    let json = stdout_json(&assert);
    assert_eq!(json["error"]["code"], "MONITOR_QUERY_FAILED");
    assert_eq!(json["error"]["details"]["apiCode"], 123);

    let server = MockServer::start(|history, request| {
        if request.path_ends_with("/logQuery") {
            return MockResponse::json(202, json!({ "code": 0, "data": "not-a-list" }));
        }
        standard_login_response(history, request)
    });
    let home = monitor_home(&server);
    let assert = cosmic(home.path())
        .args(["monitor", "query", "--trace-id", "bf94dffc1e3146ce"])
        .assert()
        .code(5);
    let json = stdout_json(&assert);
    assert_eq!(json["error"]["code"], "MONITOR_RESPONSE_INVALID");
    assert_eq!(json["error"]["details"]["stage"], "query");
}

#[test]
fn query_empty_result_is_success() {
    let server = MockServer::start(|history, request| {
        if request.path_ends_with("/logQuery") {
            return MockResponse::json(202, json!({ "code": 0, "data": [] }));
        }
        standard_login_response(history, request)
    });
    let home = monitor_home(&server);
    let assert = cosmic(home.path())
        .args([
            "monitor",
            "query",
            "--trace-id",
            "bf94dffc1e3146ce",
            "--hours",
            "1",
        ])
        .assert()
        .code(0);
    let json = stdout_json(&assert);
    assert_eq!(json["success"], Value::Bool(true), "{json}");
    assert_eq!(json["data"]["recordCount"], 0);
    assert_eq!(json["data"]["analysis"]["total"], 0);
}

#[test]
fn query_invalid_arguments_fail_before_network() {
    let server =
        MockServer::start(|_history, _request| MockResponse::json(500, json!({ "code": 500 })));
    let home = monitor_home(&server);
    for args in [
        vec!["monitor", "query", "--start-time", "2026/12/24"],
        vec!["monitor", "query", "--hours", "0"],
        vec!["monitor", "query", "--size", "0"],
    ] {
        let assert = cosmic(home.path()).args(args).assert().code(2);
        let json = stdout_json(&assert);
        assert_eq!(json["error"]["code"], "INVALID_ARGUMENT");
        assert_eq!(json["data"], json!({}));
    }
    assert!(server.requests().is_empty());
}

#[test]
fn monitor_config_masking_and_missing_credentials() {
    let server = MockServer::start(|_history, _request| MockResponse::json(404, json!({})));
    let env_with_secret = monitor_environments(&server);
    let home = TempDir::new().expect("temp home");
    write_home(home.path(), &env_with_secret);

    let assert = cosmic(home.path()).args(["env", "list"]).assert().code(0);
    let json = stdout_json(&assert);
    let item = &json["data"]["environments"][0];
    assert_eq!(item["monitor_user"], "admin");
    assert!(item.get("monitor_password").is_none());
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
    assert!(!stdout.contains(MONITOR_PASSWORD));

    let assert = cosmic(home.path())
        .args(["env", "show", "--id", "demo_uat"])
        .assert()
        .code(0);
    let json = stdout_json(&assert);
    assert_eq!(json["data"]["monitor_user"], "admin");
    assert!(json["data"]["monitor_password"].is_null());
    assert!(!String::from_utf8_lossy(&assert.get_output().stdout).contains(MONITOR_PASSWORD));

    let assert = cosmic(home.path())
        .args(["env", "show", "--id", "demo_uat", "--show-secrets"])
        .assert()
        .code(0);
    let json = stdout_json(&assert);
    assert_eq!(json["data"]["monitor_password"], MONITOR_PASSWORD);

    let missing = r#"[{
      "id": "demo_uat",
      "name": "缺少 Monitor 凭据",
      "domain": "https://example.com/ierp",
      "tenantid": "demo-ierp",
      "accountId": "acct"
    }]"#;
    let home = TempDir::new().expect("temp home");
    write_home(home.path(), missing);
    let assert = cosmic(home.path())
        .args(["monitor", "login"])
        .assert()
        .code(3);
    let json = stdout_json(&assert);
    assert_eq!(json["error"]["code"], "MONITOR_CONFIG_MISSING");
    assert_eq!(json["error"]["details"]["field"], "monitor_user");
    assert_eq!(json["execution"]["env"], "demo_uat");

    let normalized = r#"[{
      "id": "demo_uat",
      "name": "已含 Monitor 路径",
      "domain": "https://example.com/ierp/monitor/eye",
      "tenantid": "demo-ierp",
      "accountId": "acct",
      "monitor_user": "admin",
      "monitor_password": "unit-test-monitor-pass"
    }]"#;
    let home = TempDir::new().expect("temp home");
    write_home(home.path(), normalized);
    let assert = cosmic(home.path())
        .args(["monitor", "status"])
        .assert()
        .code(0);
    let json = stdout_json(&assert);
    assert_eq!(
        json["data"]["monitorUrl"],
        "https://example.com/ierp/monitor/eye"
    );
    assert_eq!(json["data"]["cached"], Value::Bool(false));
}

#[test]
fn monitor_env_add_secret_conflict_is_exit_2() {
    let home = TempDir::new().expect("temp home");
    write_home(home.path(), "[]");
    let assert = cosmic(home.path())
        .args([
            "env",
            "add",
            "--id",
            "new_env",
            "--name",
            "新环境",
            "--domain",
            "https://example.com/ierp",
            "--account-id",
            "acct",
            "--tenantid",
            "ierp",
            "--monitor-password",
            "inline-secret",
            "--monitor-password-stdin",
        ])
        .assert()
        .code(2);
    assert_eq!(
        stdout_json(&assert)["error"]["code"],
        Value::String("INVALID_ARGUMENT".into())
    );
}

#[test]
fn monitor_external_cookie_skips_verify_and_login() {
    let server = MockServer::start(|_history, request| {
        if request.path_ends_with("/logQuery") {
            assert_eq!(request.header("monitor-csrf-token"), Some("csrf-ext"));
            assert!(
                request
                    .cookies()
                    .get("MONITOR_SESSION")
                    .is_some_and(|value| value == "secret-monitor-cookie")
            );
            return MockResponse::json(
                202,
                json!({
                    "code": 0,
                    "data": [{ "level": "INFO", "message": "hello from external session" }]
                }),
            );
        }
        MockResponse::json(404, json!({ "code": 404 }))
    });
    let home = TempDir::new().expect("temp home");
    write_home(
        home.path(),
        &format!(
            r#"[{{
              "id": "demo_uat",
              "name": "SSO Monitor",
              "domain": "{}",
              "tenantid": "demo-ierp",
              "accountId": "acct"
            }}]"#,
            server.domain()
        ),
    );

    let assert = cosmic(home.path())
        .args([
            "monitor",
            "query",
            "--trace-id",
            "bf94dffc1e3146ce",
            "--monitor-cookie",
            "MONITOR_SESSION=secret-monitor-cookie; SESSIONID=another;",
            "--monitor-csrf-token",
            "csrf-ext",
        ])
        .assert()
        .code(0);
    let json = stdout_json(&assert);
    assert_eq!(json["success"], Value::Bool(true), "{json}");
    assert_eq!(json["data"]["sessionReused"], Value::Bool(true));
    assert_eq!(json["data"]["recordCount"], 1);
    assert_eq!(server.request_count("/verifyCode"), 0);
    assert_eq!(server.request_count("/login"), 0);
    assert_eq!(server.request_count("/user/info"), 0);
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
    assert!(!stdout.contains("secret-monitor-cookie"));
}

#[test]
fn monitor_query_302_returns_monitor_sso_redirect() {
    let server = MockServer::start(|_history, _request| {
        MockResponse::json_with_headers(
            302,
            json!({}),
            vec![(
                "Location",
                "https://idp.example.com/oauth/authorize?client_id=monitor&state=secret-state",
            )],
        )
    });
    let home = TempDir::new().expect("temp home");
    write_home(
        home.path(),
        &format!(
            r#"[{{
              "id": "demo_uat",
              "name": "SSO Monitor",
              "domain": "{}",
              "tenantid": "demo-ierp",
              "accountId": "acct"
            }}]"#,
            server.domain()
        ),
    );

    let assert = cosmic(home.path())
        .args([
            "monitor",
            "query",
            "--trace-id",
            "bf94dffc1e3146ce",
            "--monitor-cookie",
            "MONITOR_SESSION=secret-monitor-cookie",
        ])
        .assert()
        .code(3);
    let json = stdout_json(&assert);
    assert_eq!(json["success"], Value::Bool(false));
    assert_eq!(json["error"]["code"], "MONITOR_SSO_REDIRECT");
    assert_eq!(json["error"]["details"]["idp_host"], "idp.example.com");
    assert_eq!(json["error"]["details"]["stage"], "monitor.logQuery");
    assert!(
        json["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("苍穹")
    );
    assert!(
        json["error"]["hint"]
            .as_str()
            .unwrap_or("")
            .contains("--monitor-cookie")
    );
    assert_eq!(server.request_count("/logQuery"), 1);
    assert_eq!(server.request_count("/verifyCode"), 0);
    assert_eq!(server.request_count("/login"), 0);
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
    assert!(!stdout.contains("secret-monitor-cookie"));
    assert!(!stdout.contains("secret-state"));
}

#[test]
fn monitor_login_302_returns_monitor_sso_redirect() {
    let server = MockServer::start(|_history, _request| {
        MockResponse::json_with_headers(
            302,
            json!({}),
            vec![(
                "Location",
                "https://idp.example.com/oauth2/authorize?client_id=monitor",
            )],
        )
    });
    let home = monitor_home(&server);

    let assert = cosmic(home.path())
        .args(["monitor", "login"])
        .assert()
        .code(3);
    let json = stdout_json(&assert);
    assert_eq!(json["error"]["code"], "MONITOR_SSO_REDIRECT");
    assert_eq!(json["error"]["details"]["idp_host"], "idp.example.com");
    assert_eq!(json["error"]["details"]["stage"], "monitor.verifyCode");
    assert_eq!(server.request_count("/login"), 0);
}

#[test]
fn monitor_external_cookie_401_returns_session_expired() {
    let server = MockServer::start(|_history, _request| {
        MockResponse::json(401, json!({ "code": 401, "message": "session expired" }))
    });
    let home = TempDir::new().expect("temp home");
    write_home(
        home.path(),
        &format!(
            r#"[{{
              "id": "demo_uat",
              "name": "SSO Monitor",
              "domain": "{}",
              "tenantid": "demo-ierp",
              "accountId": "acct"
            }}]"#,
            server.domain()
        ),
    );

    let assert = cosmic(home.path())
        .args([
            "monitor",
            "query",
            "--trace-id",
            "bf94dffc1e3146ce",
            "--monitor-cookie",
            "MONITOR_SESSION=secret-monitor-cookie",
        ])
        .assert()
        .code(3);
    let json = stdout_json(&assert);
    assert_eq!(json["error"]["code"], "MONITOR_SESSION_EXPIRED");
    assert_eq!(json["error"]["details"]["stage"], "query");
    assert_eq!(server.request_count("/verifyCode"), 0);
    assert_eq!(server.request_count("/login"), 0);
    assert!(
        !String::from_utf8_lossy(&assert.get_output().stdout).contains("secret-monitor-cookie")
    );
}
