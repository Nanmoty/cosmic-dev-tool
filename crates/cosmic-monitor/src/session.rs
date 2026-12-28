//! Monitor Eye 会话、Cookie 与本地缓存。

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use cosmic_common::error::CosmicError;
use cosmic_common::http::HeaderMap;
use cosmic_common::paths;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// 会话缓存结构版本；版本变化时旧缓存自动失效。
pub const SESSION_CACHE_VERSION: u32 = 1;
/// 会话缓存有效期（秒）。
pub const SESSION_TTL_SECONDS: i64 = 1800;

/// 认证会话（不实现 `Debug`，避免 Cookie/CSRF 被意外打印）。
#[derive(Clone, Serialize, Deserialize)]
pub struct MonitorSession {
    /// 环境 id。
    pub env_id: String,
    /// Monitor Eye 基础地址。
    pub base_url: String,
    /// 登录用户名。
    pub username: String,
    /// 认证 Cookie。
    pub cookies: BTreeMap<String, String>,
    /// CSRF Token。
    pub csrf_token: String,
    /// 创建时间（Unix 秒）。
    pub created_at: i64,
}

impl MonitorSession {
    /// 构造 Cookie 请求头值。
    pub fn cookie_header(&self) -> String {
        cookie_header(&self.cookies)
    }
}

/// 缓存加载结果。
pub enum SessionLoad {
    /// 无缓存。
    Missing,
    /// 缓存有效且在 TTL 内。
    Fresh(MonitorSession),
    /// 缓存已过期。
    Expired,
    /// 环境、地址、用户或版本不匹配。
    Mismatch,
    /// 缓存损坏或字段非法。
    Corrupt,
}

#[derive(Serialize, Deserialize)]
struct SessionCacheFile {
    version: u32,
    env_id: String,
    base_url: String,
    username: String,
    cookies: BTreeMap<String, String>,
    csrf_token: String,
    created_at: i64,
}

/// 加载缓存并按环境、地址、用户名、版本与 TTL 校验。
pub fn load_session(
    tool_dir: &Path,
    env_id: &str,
    base_url: &str,
    username: &str,
    now: i64,
) -> SessionLoad {
    let path = paths::monitor_session_path(tool_dir, env_id, username);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return SessionLoad::Missing,
        Err(_) => return SessionLoad::Corrupt,
    };
    let raw = cosmic_common::fsutil::strip_utf8_bom(&bytes).to_vec();
    // 新格式为 DPAPI/本机密钥加密信封；兼容读取旧版明文 JSON 并立即迁移为密文。
    let (plaintext, legacy_plaintext) = match cosmic_common::credentials::open_bytes(&raw) {
        Ok(plaintext) => (plaintext, false),
        Err(_) => (raw, true),
    };
    let Ok(cache) = serde_json::from_slice::<SessionCacheFile>(&plaintext) else {
        return SessionLoad::Corrupt;
    };
    if cache.version != SESSION_CACHE_VERSION
        || cache.env_id != env_id
        || cache.base_url != base_url
        || cache.username != username
    {
        return SessionLoad::Mismatch;
    }
    if cache.csrf_token.trim().is_empty() || cache.cookies.is_empty() {
        return SessionLoad::Corrupt;
    }
    let age = now - cache.created_at;
    if !(-SESSION_TTL_SECONDS..=SESSION_TTL_SECONDS).contains(&age) {
        return SessionLoad::Expired;
    }
    let session = MonitorSession {
        env_id: cache.env_id,
        base_url: cache.base_url,
        username: cache.username,
        cookies: cache.cookies,
        csrf_token: cache.csrf_token,
        created_at: cache.created_at,
    };
    if legacy_plaintext {
        let _ = save_session(tool_dir, &session);
    }
    SessionLoad::Fresh(session)
}

/// 保存会话缓存（原子写入；失败由调用方决定是否告警）。
pub fn save_session(tool_dir: &Path, session: &MonitorSession) -> std::io::Result<()> {
    let path = paths::monitor_session_path(tool_dir, &session.env_id, &session.username);
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("会话缓存路径缺少父目录"))?;
    fs::create_dir_all(dir)?;
    let cache = SessionCacheFile {
        version: SESSION_CACHE_VERSION,
        env_id: session.env_id.clone(),
        base_url: session.base_url.clone(),
        username: session.username.clone(),
        cookies: session.cookies.clone(),
        csrf_token: session.csrf_token.clone(),
        created_at: session.created_at,
    };
    let plaintext = serde_json::to_vec_pretty(&cache)?;
    let sealed = cosmic_common::credentials::seal_bytes(tool_dir, &plaintext)
        .map_err(|err| std::io::Error::other(err.message))?;
    let temp_path = dir.join(format!(
        ".monitor-session.tmp.{}.{}",
        std::process::id(),
        session.created_at
    ));
    let write_result = (|| -> std::io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp_path)?;
        file.write_all(&sealed)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&temp_path, &path) {
        let _ = fs::remove_file(&path);
        if let Err(retry_err) = fs::rename(&temp_path, &path) {
            let _ = fs::remove_file(&temp_path);
            return Err(if retry_err.kind() == std::io::ErrorKind::NotFound {
                err
            } else {
                retry_err
            });
        }
    }
    Ok(())
}

/// 删除当前环境/账号的会话缓存；返回是否实际删除了文件。
pub fn clear_session_cache(tool_dir: &Path, env_id: &str, username: &str) -> std::io::Result<bool> {
    let path = paths::monitor_session_path(tool_dir, env_id, username);
    match fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

/// 会话缓存路径（用于日志/诊断，不输出内容）。
pub fn session_cache_path(tool_dir: &Path, env_id: &str, username: &str) -> PathBuf {
    paths::monitor_session_path(tool_dir, env_id, username)
}

/// 同一环境/账号的登录互斥锁，避免并发登录互相覆盖会话。
pub struct SessionLock {
    path: PathBuf,
}

impl SessionLock {
    /// 获取登录锁；最多等待 20 秒，超过 120 秒的锁视为残留。
    pub fn acquire(tool_dir: &Path, env_id: &str, username: &str) -> Result<Self, CosmicError> {
        let dir = tool_dir.join("db");
        fs::create_dir_all(&dir).map_err(|err| {
            CosmicError::new(
                "MONITOR_SESSION_IO_FAILED",
                format!("无法创建会话缓存目录 {}：{err}", dir.display()),
            )
            .with_details(json!({ "path": dir.display().to_string() }))
        })?;
        let user_hash = &cosmic_common::utils::sha256_hex(username.as_bytes())[..12];
        let path = dir.join(format!(".monitor-login-{env_id}-{user_hash}.lock"));
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    let _ = writeln!(file, "pid={}", std::process::id());
                    return Ok(Self { path });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    if is_stale(&path, Duration::from_secs(120)) {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    if Instant::now() >= deadline {
                        return Err(CosmicError::new(
                            "MONITOR_LOGIN_IN_PROGRESS",
                            "Monitor Eye 登录正在进行中，请稍后重试",
                        )
                        .with_hint("等待其他进程完成登录后重新运行命令。"));
                    }
                    thread::sleep(Duration::from_millis(100));
                }
                Err(err) => {
                    return Err(CosmicError::new(
                        "MONITOR_SESSION_IO_FAILED",
                        format!("创建登录锁失败 {}：{err}", path.display()),
                    )
                    .with_details(json!({ "path": path.display().to_string() })));
                }
            }
        }
    }
}

impl Drop for SessionLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn is_stale(path: &Path, max_age: Duration) -> bool {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| modified.elapsed().ok())
        .map(|age| age > max_age)
        .unwrap_or(false)
}

/// 从响应头合并 `Set-Cookie` 到 Cookie 集合。
pub fn apply_set_cookie_headers(cookies: &mut BTreeMap<String, String>, headers: &HeaderMap) {
    for value in headers.get_all("set-cookie") {
        let Ok(raw) = value.to_str() else {
            continue;
        };
        apply_set_cookie(cookies, raw);
    }
}

fn apply_set_cookie(cookies: &mut BTreeMap<String, String>, raw: &str) {
    let mut parts = raw.split(';');
    let Some(first) = parts.next() else {
        return;
    };
    let Some((name, value)) = first.trim().split_once('=') else {
        return;
    };
    let name = name.trim();
    let value = value.trim();
    if name.is_empty() || name.contains(['\r', '\n']) || value.contains(['\r', '\n']) {
        return;
    }
    let mut remove = value.is_empty();
    for attr in parts {
        let attr = attr.trim();
        if let Some((key, val)) = attr.split_once('=')
            && key.trim().eq_ignore_ascii_case("max-age")
            && let Ok(seconds) = val.trim().parse::<i64>()
            && seconds <= 0
        {
            remove = true;
        }
    }
    if remove {
        cookies.remove(name);
    } else {
        cookies.insert(name.to_string(), value.to_string());
    }
}

/// 构造 `Cookie` 请求头。
pub fn cookie_header(cookies: &BTreeMap<String, String>) -> String {
    cookies
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic_common::http::HeaderValue;

    fn sample_session() -> MonitorSession {
        let mut cookies = BTreeMap::new();
        cookies.insert("KERPSESSIONID".into(), "abc".into());
        MonitorSession {
            env_id: "demo_uat".into(),
            base_url: "https://example.com/ierp/monitor/eye".into(),
            username: "admin".into(),
            cookies,
            csrf_token: "csrf-token".into(),
            created_at: 1_000,
        }
    }

    #[test]
    fn cache_roundtrip_and_isolation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let session = sample_session();
        save_session(dir.path(), &session).expect("save");
        match load_session(dir.path(), "demo_uat", &session.base_url, "admin", 1_100) {
            SessionLoad::Fresh(loaded) => {
                assert_eq!(loaded.csrf_token, "csrf-token");
                assert_eq!(loaded.cookies["KERPSESSIONID"], "abc");
            }
            other => panic!("expected fresh, got {}", session_load_name(&other)),
        }
        assert!(matches!(
            load_session(dir.path(), "demo_uat", &session.base_url, "admin", 2_900),
            SessionLoad::Expired
        ));
        assert!(matches!(
            load_session(
                dir.path(),
                "demo_uat",
                "https://other/ierp/monitor/eye",
                "admin",
                1_100
            ),
            SessionLoad::Mismatch
        ));
        assert!(matches!(
            load_session(dir.path(), "demo_uat", &session.base_url, "other", 1_100),
            SessionLoad::Missing
        ));
    }

    fn session_load_name(load: &SessionLoad) -> &'static str {
        match load {
            SessionLoad::Missing => "missing",
            SessionLoad::Fresh(_) => "fresh",
            SessionLoad::Expired => "expired",
            SessionLoad::Mismatch => "mismatch",
            SessionLoad::Corrupt => "corrupt",
        }
    }

    #[test]
    fn cache_clears_current_account_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        let session = sample_session();
        save_session(dir.path(), &session).expect("save");
        assert!(!clear_session_cache(dir.path(), "demo_uat", "other").expect("clear"));
        assert!(clear_session_cache(dir.path(), "demo_uat", "admin").expect("clear"));
        assert!(!clear_session_cache(dir.path(), "demo_uat", "admin").expect("clear again"));
    }

    #[test]
    fn cache_is_encrypted_and_legacy_plaintext_is_migrated() {
        let dir = tempfile::tempdir().expect("tempdir");
        let session = sample_session();
        save_session(dir.path(), &session).expect("save");
        let path = paths::monitor_session_path(dir.path(), "demo_uat", "admin");
        let stored = fs::read_to_string(&path).expect("read cache");
        assert!(!stored.contains("KERPSESSIONID"));
        assert!(!stored.contains("csrf-token"));
        assert!(!stored.contains("\"cookies\""));

        // 写入旧版明文缓存，加载时应返回 Fresh 并迁移为密文文件。
        fs::remove_file(&path).expect("remove encrypted cache");
        let legacy = json!({
            "version": SESSION_CACHE_VERSION,
            "env_id": "demo_uat",
            "base_url": session.base_url,
            "username": "admin",
            "cookies": { "KERPSESSIONID": "abc" },
            "csrf_token": "csrf-token",
            "created_at": 1_000,
        });
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(&path, serde_json::to_vec(&legacy).expect("legacy json")).expect("write legacy");
        assert!(matches!(
            load_session(dir.path(), "demo_uat", &session.base_url, "admin", 1_100),
            SessionLoad::Fresh(_)
        ));
        let migrated = fs::read_to_string(&path).expect("read migrated cache");
        assert!(!migrated.contains("KERPSESSIONID"));
        assert!(!migrated.contains("csrf-token"));
    }

    #[test]
    fn set_cookie_parsing_handles_values_and_removal() {
        let mut cookies = BTreeMap::new();
        apply_set_cookie(&mut cookies, "sid=abc; Path=/; HttpOnly");
        apply_set_cookie(&mut cookies, "verifyCode=XY12; Path=/");
        assert_eq!(cookies["sid"], "abc");
        assert_eq!(cookies["verifyCode"], "XY12");
        apply_set_cookie(&mut cookies, "sid=; Max-Age=0");
        assert!(!cookies.contains_key("sid"));
        assert_eq!(cookie_header(&cookies), "verifyCode=XY12");
    }

    #[test]
    fn set_cookie_headers_merge_multiple_values() {
        let mut headers = HeaderMap::new();
        headers.append("set-cookie", HeaderValue::from_static("a=1; Path=/"));
        headers.append("set-cookie", HeaderValue::from_static("b=2; HttpOnly"));
        let mut cookies = BTreeMap::new();
        apply_set_cookie_headers(&mut cookies, &headers);
        assert_eq!(cookies.len(), 2);
        assert_eq!(cookies["a"], "1");
        assert_eq!(cookies["b"], "2");
    }
}
