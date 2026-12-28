//! SSO 会话鉴权 CLI 集成测试：Cookie 导入/状态/清除、明文脱敏、SSO 302 诊断。

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use assert_cmd::Command;
use assert_cmd::assert::Assert;
use serde_json::Value;
use tempfile::TempDir;

const CONFIG: &str = r#"{
  "user": "tester",
  "appId": "demo_app",
  "appSecret": "fake-secret",
  "defaultEnv": "demo_uat"
}"#;

const SECRET_COOKIE: &str = "KERPSESSIONIDtenant-a=super-secret-cookie-value; SESSIONID=abc";
const SECRET_VALUE: &str = "super-secret-cookie-value";

fn cosmic(home: &Path) -> Command {
    let mut cmd = Command::cargo_bin("cosmic-dev-tool").expect("binary cosmic-dev-tool");
    cmd.env("COSMIC_HOME", home)
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("COSMIC_LOG_LEVEL", "debug")
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("ALL_PROXY")
        .env_remove("http_proxy")
        .env_remove("https_proxy")
        .env_remove("all_proxy")
        .env_remove("COSMIC_CONFIG")
        .env_remove("COSMIC_ENV")
        .env_remove("COSMIC_WORKSPACE")
        .env_remove("COSMIC_SESSION_COOKIE")
        .env_remove("COSMIC_APP_TOKEN")
        .env_remove("COSMIC_ACCESS_TOKEN")
        .env_remove("COSMIC_CONFIRM_ACCESS_TOKEN")
        .env_remove("COSMIC_NO_PERSIST")
        .env_remove("COSMIC_PROXY")
        .env_remove("COSMIC_CACERT")
        .env_remove("COSMIC_MONITOR_COOKIE")
        .env_remove("COSMIC_MONITOR_CSRF_TOKEN");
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

fn env_with_domain(domain: &str, session_required: bool) -> String {
    format!(
        r#"[{{
          "id": "demo_uat",
          "name": "SSO 测试环境",
          "domain": "{domain}",
          "tenantid": "demo-ierp",
          "accountId": "acct",
          "session_required": {session_required}
        }}]"#
    )
}

fn single_env_home(domain: &str, session_required: bool) -> TempDir {
    let home = TempDir::new().expect("temp home");
    write_home(home.path(), &env_with_domain(domain, session_required));
    home
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file() {
                files.push(path);
            }
        }
    }
    files
}

fn assert_no_secret_under(dir: &Path, secret: &str) {
    for path in files_under(dir) {
        let bytes = fs::read(&path).expect("读取文件");
        assert!(
            !bytes
                .windows(secret.len())
                .any(|window| window == secret.as_bytes()),
            "文件 {} 出现明文敏感值",
            path.display()
        );
    }
}

fn future_epoch(seconds: i64) -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("系统时间")
        .as_secs() as i64
        + seconds
}

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    path: String,
}

impl RecordedRequest {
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
    fn redirect(location: &str) -> Self {
        Self {
            status: 302,
            headers: vec![("Location".to_string(), location.to_string())],
            body: b"{}".to_vec(),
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
        F: Fn(&RecordedRequest) -> MockResponse + Send + 'static,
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
                let response = handler(&request);
                requests_thread.lock().expect("history lock").push(request);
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
        self.requests()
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
    let path = target.split('?').next().unwrap_or(&target).to_string();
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
    if content_length > 0 {
        let mut body = vec![0_u8; content_length];
        reader.read_exact(&mut body)?;
    }
    Ok(RecordedRequest { method, path })
}

fn write_response(mut stream: TcpStream, response: MockResponse) -> std::io::Result<()> {
    let reason = match response.status {
        200 => "OK",
        302 => "Found",
        401 => "Unauthorized",
        404 => "Not Found",
        _ => "Response",
    };
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\nContent-Type: application/json\r\n",
        response.status,
        reason,
        response.body.len()
    );
    for (name, value) in &response.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(&response.body)?;
    stream.flush()
}

#[test]
fn auth_import_cookie_encrypts_redacts_status_and_clear() {
    let home = single_env_home("https://portal.example.com/ierp", true);
    let future = future_epoch(48 * 3600);

    let import = cosmic(home.path())
        .args([
            "--env",
            "demo_uat",
            "auth",
            "import-cookie",
            "--stdin",
            "--expires-at",
            &future.to_string(),
        ])
        .write_stdin(format!("{SECRET_COOKIE}\n"))
        .assert()
        .code(0);
    let json = stdout_json(&import);
    assert_eq!(json["success"], Value::Bool(true), "{json}");
    assert_eq!(json["data"]["imported"], Value::Bool(true));
    assert_eq!(json["data"]["persisted"], Value::Bool(true));
    assert_eq!(json["data"]["cookieCount"], 2);
    assert_eq!(json["data"]["source"], "stdin");
    assert_eq!(json["data"]["env"], "demo_uat");
    assert_eq!(json["data"]["expiresAt"], future);
    assert_eq!(json["data"]["expiresSoon"], Value::Bool(false));
    let names = json["data"]["cookieNames"].as_array().expect("cookieNames");
    assert!(names.iter().any(|name| name == "KERPSESSIONIDtenant-a"));
    assert!(names.iter().any(|name| name == "SESSIONID"));
    let stdout = String::from_utf8_lossy(&import.get_output().stdout);
    assert!(!stdout.contains(SECRET_VALUE));
    assert!(!stdout.contains("SESSIONID=abc"));

    let store_path = home.path().join("db").join("auth-credentials.dat");
    assert!(store_path.exists(), "凭据库文件应已创建");
    let raw = fs::read(&store_path).expect("读取凭据库");
    assert!(
        !raw.windows(SECRET_VALUE.len())
            .any(|window| window == SECRET_VALUE.as_bytes()),
        "凭据库不得出现明文 Cookie"
    );
    assert_no_secret_under(home.path(), SECRET_VALUE);

    let status = cosmic(home.path())
        .args(["--env", "demo_uat", "auth", "status"])
        .assert()
        .code(0);
    let json = stdout_json(&status);
    assert_eq!(json["success"], Value::Bool(true), "{json}");
    assert_eq!(json["data"]["provider"], "session-cookie");
    assert_eq!(json["data"]["cookieConfigured"], Value::Bool(true));
    assert_eq!(json["data"]["cookieExpiresAt"], future);
    assert_eq!(json["data"]["sessionRequired"], Value::Bool(true));
    assert!(
        json["data"]["cookieSource"]
            .as_str()
            .unwrap_or("")
            .contains("credential")
    );
    let stdout = String::from_utf8_lossy(&status.get_output().stdout);
    assert!(!stdout.contains(SECRET_VALUE));

    let clear = cosmic(home.path())
        .args(["--env", "demo_uat", "auth", "clear"])
        .assert()
        .code(0);
    let json = stdout_json(&clear);
    assert_eq!(json["success"], Value::Bool(true), "{json}");
    assert_eq!(json["data"]["removed"], Value::Bool(true));
    assert_eq!(json["data"]["credentialKey"], "demo_uat:session");

    let status = cosmic(home.path())
        .args(["--env", "demo_uat", "auth", "status"])
        .assert()
        .code(0);
    let json = stdout_json(&status);
    assert_eq!(json["data"]["provider"], "app-secret");
    assert_eq!(json["data"]["cookieConfigured"], Value::Bool(false));
    assert_no_secret_under(home.path(), SECRET_VALUE);
}

#[test]
fn auth_import_cookie_no_persist_does_not_write_store() {
    let home = single_env_home("https://portal.example.com/ierp", true);
    let future = future_epoch(48 * 3600);
    let import = cosmic(home.path())
        .args([
            "--env",
            "demo_uat",
            "--no-persist",
            "auth",
            "import-cookie",
            "--stdin",
            "--expires-at",
            &future.to_string(),
        ])
        .write_stdin(format!("{SECRET_COOKIE}\n"))
        .assert()
        .code(0);
    let json = stdout_json(&import);
    assert_eq!(json["success"], Value::Bool(true), "{json}");
    assert_eq!(json["data"]["imported"], Value::Bool(true));
    assert_eq!(json["data"]["persisted"], Value::Bool(false));
    assert!(
        !home.path().join("db").join("auth-credentials.dat").exists(),
        "--no-persist 不得写入凭据库"
    );
    assert_no_secret_under(home.path(), SECRET_VALUE);
}

#[test]
fn auth_import_cookie_rejects_expired_cookie() {
    let home = single_env_home("https://portal.example.com/ierp", true);
    let assert = cosmic(home.path())
        .args([
            "--env",
            "demo_uat",
            "auth",
            "import-cookie",
            "--stdin",
            "--expires-at",
            "1",
        ])
        .write_stdin(format!("{SECRET_COOKIE}\n"))
        .assert()
        .code(3);
    let json = stdout_json(&assert);
    assert_eq!(json["success"], Value::Bool(false));
    assert_eq!(json["error"]["code"], "AUTH_COOKIE_EXPIRED");
    assert!(!home.path().join("db").join("auth-credentials.dat").exists());
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
    assert!(!stdout.contains(SECRET_VALUE));
}

#[test]
fn env_test_verbose_reports_sso_redirect_without_secret() {
    let server = MockServer::start(|_request| {
        MockResponse::redirect(
            "https://idp.example.com/oauth/authorize?client_id=cosmic&state=secret-state-123",
        )
    });
    let home = single_env_home(&server.domain(), true);

    let assert = cosmic(home.path())
        .args([
            "--verbose",
            "--cookie",
            SECRET_COOKIE,
            "env",
            "test",
            "--id",
            "demo_uat",
        ])
        .assert()
        .code(3);
    let json = stdout_json(&assert);
    assert_eq!(json["success"], Value::Bool(false), "{json}");
    assert_eq!(json["error"]["code"], "AUTH_SSO_REDIRECT");
    assert_eq!(json["error"]["details"]["stage"], "getAppToken");
    assert_eq!(json["error"]["details"]["idp_host"], "idp.example.com");
    assert!(
        json["error"]["details"]["redirect_url"]
            .as_str()
            .unwrap_or("")
            .starts_with("https://idp.example.com/")
    );
    assert!(
        json["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("SSO 网关重定向")
    );
    let requests = server.requests();
    assert_eq!(requests.len(), 1, "SSO 302 不得自动重试：{requests:?}");
    assert!(requests[0].path.ends_with("/api/getAppToken.do"));
    assert_eq!(requests[0].method, "POST");

    let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr);
    assert!(!stdout.contains(SECRET_VALUE));
    assert!(!stderr.contains(SECRET_VALUE));
    assert_no_secret_under(home.path(), SECRET_VALUE);
}

#[test]
fn env_doctor_reports_sso_gateway_and_endpoint_checks() {
    let server = MockServer::start(|_request| {
        MockResponse::redirect(
            "https://idp.example.com/oauth/authorize?client_id=cosmic&state=doctor-state",
        )
    });
    let home = single_env_home(&server.domain(), true);

    let assert = cosmic(home.path())
        .args([
            "--verbose",
            "--cookie",
            SECRET_COOKIE,
            "env",
            "doctor",
            "--id",
            "demo_uat",
        ])
        .assert()
        .code(0);
    let json = stdout_json(&assert);
    assert_eq!(json["success"], Value::Bool(true), "{json}");
    assert_eq!(json["data"]["gatewaySso"], Value::Bool(true));
    assert_eq!(json["data"]["authProvider"], "session-cookie");
    assert_eq!(json["data"]["ok"], Value::Bool(false));
    let checks = json["data"]["checks"].as_array().expect("checks");
    let names: Vec<&str> = checks
        .iter()
        .filter_map(|check| check["name"].as_str())
        .collect();
    for expected in ["config", "dns", "tcp", "tls", "gateway", "auth", "metadata"] {
        assert!(
            names.contains(&expected),
            "缺少检查项 {expected}：{checks:?}"
        );
    }
    let check = |name: &str| {
        checks
            .iter()
            .find(|check| check["name"] == name)
            .unwrap_or_else(|| panic!("缺少检查项 {name}"))
    };
    assert_eq!(check("tls")["status"], "skipped");
    assert_eq!(check("gateway")["status"], "ok");
    assert_eq!(check("auth")["status"], "ok");
    assert_eq!(check("metadata")["status"], "fail");
    assert_eq!(check("metadata")["code"], "AUTH_SSO_REDIRECT");
    assert_eq!(server.request_count("/api/getAppToken.do"), 1);
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
    assert!(!stdout.contains(SECRET_VALUE));
    assert_no_secret_under(home.path(), SECRET_VALUE);
}
