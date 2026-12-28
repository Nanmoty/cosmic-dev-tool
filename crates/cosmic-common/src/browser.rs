//! 浏览器会话 Cookie 只读提取（Chromium 系：Edge / Chrome）。
//!
//! - 只复制浏览器 Cookie 数据库到临时目录后以只读方式查询，绝不写入浏览器数据；
//! - Windows 下通过系统自带 `winsqlite3.dll` 读取 SQLite，无需额外 C 编译依赖；
//! - 使用 Local State 中 DPAPI 保护的密钥 + AES-256-GCM 解密 v10 Cookie；
//! - 新版 App-Bound（v20）或其他无法离线解密的格式给出明确错误，并提示改用 `--stdin`。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::cookie::{cookie_header, parse_cookie_header};
use crate::error::CosmicError;
use crate::utils::now_epoch_seconds;

/// 提取结果（只包含汇总信息与可安全记录的数量，不含明文 Cookie）。
pub struct ExtractedCookies {
    /// 合并后的 Cookie 头值。
    pub header: String,
    /// Cookie 数量。
    pub count: usize,
    /// 最早过期时间（Unix 秒）；会话 Cookie 不参与计算，全部为会话 Cookie 时为 None。
    pub expires_at: Option<i64>,
    /// 浏览器标识（edge / chrome）。
    pub browser: String,
    /// 跳过（无法解密或已过期）的 Cookie 数量。
    pub skipped: usize,
}

#[derive(Debug)]
struct RawCookie {
    host_key: String,
    name: String,
    value: String,
    encrypted: Vec<u8>,
    expires_utc: i64,
}

/// 从指定浏览器的本地 Cookie 库只读提取适用于 `host` 的 Cookie。
pub fn extract_browser_cookies(browser: &str, host: &str) -> Result<ExtractedCookies, CosmicError> {
    let browser = browser.trim().to_ascii_lowercase();
    if browser != "edge" && browser != "chrome" {
        return Err(CosmicError::new(
            "INVALID_ARGUMENT",
            format!("不支持的浏览器：{browser}（仅支持 edge / chrome）"),
        ));
    }
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return Err(CosmicError::new(
            "CONFIG_INVALID_DOMAIN",
            "无法确定要提取 Cookie 的主机名",
        ));
    }
    let user_data_dir = browser_user_data_dir(&browser)?;
    let db_path = find_cookie_db(&user_data_dir).ok_or_else(|| {
        CosmicError::new(
            "AUTH_BROWSER_NOT_FOUND",
            format!(
                "未找到 {browser} 的 Cookie 数据库：{}",
                user_data_dir.display()
            ),
        )
        .with_hint("确认已安装该浏览器并使用当前用户登录过目标站点，或改用 `--stdin` 导入。")
    })?;
    let temp_dir = tempfile::tempdir().map_err(|err| {
        CosmicError::new(
            "AUTH_BROWSER_READ_FAILED",
            format!("创建临时目录失败：{err}"),
        )
    })?;
    let copy_path = temp_dir.path().join("Cookies.copy");
    fs::copy(&db_path, &copy_path).map_err(|err| {
        CosmicError::new(
            "AUTH_BROWSER_READ_FAILED",
            format!("复制浏览器 Cookie 数据库失败：{err}"),
        )
        .with_hint("若数据库被浏览器占用，请关闭浏览器后重试，或改用 `--stdin` 导入。")
    })?;

    let rows = read_cookie_rows(&copy_path)?;

    let key = load_windows_key(&user_data_dir);
    let now = now_epoch_seconds();
    let mut cookies: BTreeMap<String, String> = BTreeMap::new();
    let mut expires_at: Option<i64> = None;
    let mut skipped = 0usize;
    let mut decrypt_failed = 0usize;

    for row in rows {
        if !cookie_domain_matches(&row.host_key, &host) {
            continue;
        }
        let expiry = chromium_expiry_to_unix(row.expires_utc);
        if let Some(expiry) = expiry
            && expiry <= now
        {
            skipped += 1;
            continue;
        }
        let plaintext = if !row.encrypted.is_empty() {
            match decrypt_cookie(&row.encrypted, &row.host_key, key.as_deref()) {
                Ok(text) => text,
                Err(_) => {
                    decrypt_failed += 1;
                    skipped += 1;
                    continue;
                }
            }
        } else {
            row.value
        };
        if row.name.is_empty() {
            skipped += 1;
            continue;
        }
        cookies.insert(row.name, plaintext);
        if let Some(expiry) = expiry {
            expires_at = Some(expires_at.map_or(expiry, |current| current.min(expiry)));
        }
    }

    if cookies.is_empty() {
        if decrypt_failed > 0 {
            return Err(CosmicError::new(
                "AUTH_BROWSER_COOKIE_DECRYPT_FAILED",
                format!(
                    "{browser} 中有 {decrypt_failed} 条匹配 {host} 的 Cookie 无法离线解密（可能为 App-Bound 加密的 v20 格式）"
                ),
            )
            .with_details(serde_json::json!({
                "browser": browser,
                "host": host,
                "failed": decrypt_failed,
                "skipped": skipped,
            }))
            .with_hint("请改用 `auth import-cookie --env <id> --stdin` 从浏览器开发者工具复制 Cookie 头导入。"));
        }
        return Err(CosmicError::new(
            "AUTH_BROWSER_COOKIE_NOT_FOUND",
            format!("未在 {browser} 中找到适用于 {host} 的有效 Cookie"),
        )
        .with_details(serde_json::json!({ "browser": browser, "host": host }))
        .with_hint("确认已在浏览器登录目标站点且 Cookie 未过期，或改用 `--stdin` 导入。"));
    }

    let merged = cookie_header(&cookies);
    parse_cookie_header(&merged)?;
    Ok(ExtractedCookies {
        header: merged,
        count: cookies.len(),
        expires_at,
        browser,
        skipped,
    })
}

fn cookie_domain_matches(host_key: &str, host: &str) -> bool {
    let key = host_key.trim_start_matches('.').to_ascii_lowercase();
    if key.is_empty() {
        return false;
    }
    host == key || host.ends_with(&format!(".{key}"))
}

/// Chromium `expires_utc`（1601-01-01 起的微秒）转 Unix 秒；`0` 表示会话 Cookie。
fn chromium_expiry_to_unix(expires_utc: i64) -> Option<i64> {
    if expires_utc <= 0 {
        return None;
    }
    Some(expires_utc / 1_000_000 - 11_644_473_600)
}

#[cfg(windows)]
fn decrypt_cookie(encrypted: &[u8], host_key: &str, key: Option<&[u8]>) -> Result<String, String> {
    if encrypted.starts_with(b"v20") {
        return Err("App-Bound encrypted cookie (v20)".to_string());
    }
    if encrypted.starts_with(b"v10") || encrypted.starts_with(b"v11") {
        let key = key.ok_or_else(|| "缺少 DPAPI 密钥".to_string())?;
        let key: [u8; 32] = key
            .try_into()
            .map_err(|_| "DPAPI 密钥长度非法".to_string())?;
        let payload = &encrypted[3..];
        if payload.len() < 12 + 16 {
            return Err("密文长度不足".to_string());
        }
        let (nonce, ciphertext) = payload.split_at(12);
        let nonce: [u8; 12] = nonce.try_into().map_err(|_| "nonce 长度非法".to_string())?;
        let mut plaintext = crate::aes_gcm::decrypt(&key, &nonce, ciphertext)
            .ok_or_else(|| "AES-256-GCM 解密或认证失败".to_string())?;
        // 新版 Chromium 在明文前附加 SHA256(host_key)。
        if plaintext.len() > 32 {
            let digest = Sha256::digest(host_key.as_bytes());
            if plaintext[..32] == digest[..] {
                plaintext = plaintext[32..].to_vec();
            }
        }
        return Ok(String::from_utf8_lossy(&plaintext).into_owned());
    }
    if encrypted.starts_with(b"DPAPI") {
        let raw = &encrypted[5..];
        let plaintext = crate::credentials::dpapi_unprotect(raw)?;
        return Ok(String::from_utf8_lossy(&plaintext).into_owned());
    }
    // 旧版直接 DPAPI 加密（无前缀）。
    let plaintext = crate::credentials::dpapi_unprotect(encrypted)?;
    Ok(String::from_utf8_lossy(&plaintext).into_owned())
}

#[cfg(not(windows))]
fn decrypt_cookie(
    _encrypted: &[u8],
    _host_key: &str,
    _key: Option<&[u8]>,
) -> Result<String, String> {
    Err("当前平台不支持离线解密 Chromium Cookie".to_string())
}

fn load_windows_key(user_data_dir: &Path) -> Option<Vec<u8>> {
    #[cfg(windows)]
    {
        let local_state_path = user_data_dir.join("Local State");
        let bytes = fs::read(local_state_path).ok()?;
        let value: Value = serde_json::from_slice(&bytes).ok()?;
        let encoded = value.pointer("/os_crypt/encrypted_key")?.as_str()?;
        let decoded = STANDARD.decode(encoded).ok()?;
        if !decoded.starts_with(b"DPAPI") {
            return None;
        }
        crate::credentials::dpapi_unprotect(&decoded[5..]).ok()
    }
    #[cfg(not(windows))]
    {
        let _ = user_data_dir;
        None
    }
}

#[cfg(windows)]
fn read_cookie_rows(copy_path: &Path) -> Result<Vec<RawCookie>, CosmicError> {
    sqlite::read_cookie_rows(copy_path)
}

#[cfg(not(windows))]
fn read_cookie_rows(_copy_path: &Path) -> Result<Vec<RawCookie>, CosmicError> {
    Err(CosmicError::new(
        "AUTH_BROWSER_READ_FAILED",
        "浏览器 Cookie 直接提取目前仅支持 Windows；请改用 `--stdin` 导入",
    )
    .with_hint(
        "从浏览器开发者工具复制 Cookie 请求头，通过 `auth import-cookie --env <id> --stdin` 导入。",
    ))
}

#[cfg(windows)]
mod sqlite {
    use std::ffi::{CStr, CString, c_char, c_int, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::{null, null_mut};

    use super::RawCookie;
    use crate::error::CosmicError;

    #[repr(C)]
    struct Sqlite3 {
        _private: [u8; 0],
    }
    #[repr(C)]
    struct Sqlite3Stmt {
        _private: [u8; 0],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(name: *const u16) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    }

    const SQLITE_OPEN_READONLY: c_int = 0x0000_0001;
    const SQLITE_OK: c_int = 0;
    const SQLITE_ROW: c_int = 100;
    const SQLITE_DONE: c_int = 101;

    type OpenV2 =
        unsafe extern "system" fn(*const c_char, *mut *mut Sqlite3, c_int, *const c_char) -> c_int;
    type CloseV2 = unsafe extern "system" fn(*mut Sqlite3) -> c_int;
    type PrepareV2 = unsafe extern "system" fn(
        *mut Sqlite3,
        *const c_char,
        c_int,
        *mut *mut Sqlite3Stmt,
        *mut *const c_char,
    ) -> c_int;
    type Step = unsafe extern "system" fn(*mut Sqlite3Stmt) -> c_int;
    type Finalize = unsafe extern "system" fn(*mut Sqlite3Stmt) -> c_int;
    type ColumnText = unsafe extern "system" fn(*mut Sqlite3Stmt, c_int) -> *const c_char;
    type ColumnBlob = unsafe extern "system" fn(*mut Sqlite3Stmt, c_int) -> *const c_void;
    type ColumnBytes = unsafe extern "system" fn(*mut Sqlite3Stmt, c_int) -> c_int;
    type ColumnInt64 = unsafe extern "system" fn(*mut Sqlite3Stmt, c_int) -> i64;
    type Errmsg = unsafe extern "system" fn(*mut Sqlite3) -> *const c_char;

    fn load_library() -> Result<*mut c_void, CosmicError> {
        let wide: Vec<u16> = std::ffi::OsStr::new("winsqlite3.dll")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: 传入的 UTF-16 字符串以 0 结尾且在调用期间有效。
        let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
        if handle.is_null() {
            return Err(CosmicError::new(
                "AUTH_BROWSER_READ_FAILED",
                "无法加载系统 SQLite 组件 winsqlite3.dll",
            )
            .with_hint(
                "当前 Windows 版本可能缺少 winsqlite3.dll，请改用 `--stdin` 导入 Cookie。",
            ));
        }
        Ok(handle)
    }

    unsafe fn symbol<T>(library: *mut c_void, name: &str) -> Result<T, CosmicError> {
        let name =
            CString::new(name).map_err(|_| CosmicError::internal("SQLite 符号名包含 NUL"))?;
        // SAFETY: 由 LoadLibraryW 成功返回的模块句柄有效，符号名以 0 结尾。
        let address = unsafe { GetProcAddress(library, name.as_ptr()) };
        if address.is_null() {
            return Err(CosmicError::new(
                "AUTH_BROWSER_READ_FAILED",
                "winsqlite3.dll 缺少所需导出函数",
            ));
        }
        // SAFETY: 函数指针类型与 winsqlite3 的 C ABI 一致。
        Ok(unsafe { std::mem::transmute_copy(&address) })
    }

    fn text_of(ptr: *const c_char) -> String {
        if ptr.is_null() {
            return String::new();
        }
        // SAFETY: winsqlite3 返回的文本指针在下次 step/finalize 前有效。
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }

    pub fn read_cookie_rows(copy_path: &Path) -> Result<Vec<RawCookie>, CosmicError> {
        let library = load_library()?;
        struct Api {
            open_v2: OpenV2,
            close_v2: CloseV2,
            prepare_v2: PrepareV2,
            step: Step,
            finalize: Finalize,
            column_text: ColumnText,
            column_blob: ColumnBlob,
            column_bytes: ColumnBytes,
            column_int64: ColumnInt64,
            errmsg: Errmsg,
        }
        // SAFETY: 符号均来自系统 winsqlite3.dll，签名与 SQLite C API 一致。
        let api = unsafe {
            Api {
                open_v2: symbol(library, "sqlite3_open_v2")?,
                close_v2: symbol(library, "sqlite3_close_v2")?,
                prepare_v2: symbol(library, "sqlite3_prepare_v2")?,
                step: symbol(library, "sqlite3_step")?,
                finalize: symbol(library, "sqlite3_finalize")?,
                column_text: symbol(library, "sqlite3_column_text")?,
                column_blob: symbol(library, "sqlite3_column_blob")?,
                column_bytes: symbol(library, "sqlite3_column_bytes")?,
                column_int64: symbol(library, "sqlite3_column_int64")?,
                errmsg: symbol(library, "sqlite3_errmsg")?,
            }
        };
        let path = CString::new(copy_path.to_string_lossy().as_bytes())
            .map_err(|_| CosmicError::internal("Cookie 数据库路径包含 NUL"))?;
        let mut db: *mut Sqlite3 = null_mut();
        // SAFETY: path 以 0 结尾，db 为有效输出指针。
        let rc = unsafe { (api.open_v2)(path.as_ptr(), &mut db, SQLITE_OPEN_READONLY, null()) };
        if rc != SQLITE_OK || db.is_null() {
            if !db.is_null() {
                // SAFETY: db 由 open_v2 成功/部分初始化返回。
                unsafe {
                    (api.close_v2)(db);
                }
            }
            return Err(CosmicError::new(
                "AUTH_BROWSER_READ_FAILED",
                format!("打开浏览器 Cookie 数据库失败（sqlite rc={rc}）"),
            ));
        }
        let error_message = |db: *mut Sqlite3| -> String {
            // SAFETY: db 有效，errmsg 返回以 0 结尾的字符串。
            let ptr = unsafe { (api.errmsg)(db) };
            text_of(ptr)
        };
        let result = (|| -> Result<Vec<RawCookie>, CosmicError> {
            let sql = CString::new(
                "SELECT host_key, name, value, encrypted_value, expires_utc FROM cookies",
            )
            .map_err(|_| CosmicError::internal("SQL 含 NUL"))?;
            let mut stmt: *mut Sqlite3Stmt = null_mut();
            // SAFETY: db 有效，sql 以 0 结尾。
            let rc = unsafe { (api.prepare_v2)(db, sql.as_ptr(), -1, &mut stmt, null_mut()) };
            if rc != SQLITE_OK || stmt.is_null() {
                return Err(CosmicError::new(
                    "AUTH_BROWSER_READ_FAILED",
                    format!("读取浏览器 Cookie 表失败：{}", error_message(db)),
                ));
            }
            let mut rows = Vec::new();
            let mut failure: Option<String> = None;
            loop {
                // SAFETY: stmt 有效，返回状态码。
                let step = unsafe { (api.step)(stmt) };
                if step == SQLITE_ROW {
                    // SAFETY: 列索引 0..5 均在 SELECT 范围内。
                    let (host_key, name, value, encrypted, expires_utc) = unsafe {
                        let host_key = text_of((api.column_text)(stmt, 0));
                        let name = text_of((api.column_text)(stmt, 1));
                        let value = text_of((api.column_text)(stmt, 2));
                        let blob = (api.column_blob)(stmt, 3);
                        let len = (api.column_bytes)(stmt, 3);
                        let encrypted = if blob.is_null() || len <= 0 {
                            Vec::new()
                        } else {
                            std::slice::from_raw_parts(blob as *const u8, len as usize).to_vec()
                        };
                        let expires_utc = (api.column_int64)(stmt, 4);
                        (host_key, name, value, encrypted, expires_utc)
                    };
                    rows.push(RawCookie {
                        host_key,
                        name,
                        value,
                        encrypted,
                        expires_utc,
                    });
                } else if step == SQLITE_DONE {
                    break;
                } else {
                    failure = Some(error_message(db));
                    break;
                }
            }
            // SAFETY: stmt 由 prepare_v2 返回且尚未释放。
            unsafe {
                (api.finalize)(stmt);
            }
            if let Some(message) = failure {
                return Err(CosmicError::new(
                    "AUTH_BROWSER_READ_FAILED",
                    format!("查询浏览器 Cookie 失败：{message}"),
                ));
            }
            Ok(rows)
        })();
        // SAFETY: db 由 open_v2 返回。
        unsafe {
            (api.close_v2)(db);
        }
        result
    }
}

fn browser_user_data_dir(browser: &str) -> Result<PathBuf, CosmicError> {
    #[cfg(windows)]
    {
        let local_app_data = std::env::var_os("LOCALAPPDATA").ok_or_else(|| {
            CosmicError::new("AUTH_BROWSER_READ_FAILED", "缺少 LOCALAPPDATA 环境变量")
        })?;
        let root = PathBuf::from(local_app_data);
        match browser {
            "edge" => Ok(root.join("Microsoft").join("Edge").join("User Data")),
            "chrome" => Ok(root.join("Google").join("Chrome").join("User Data")),
            _ => Err(CosmicError::new(
                "INVALID_ARGUMENT",
                format!("不支持的浏览器：{browser}"),
            )),
        }
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")
            .ok_or_else(|| CosmicError::new("AUTH_BROWSER_READ_FAILED", "缺少 HOME 环境变量"))?;
        let root = PathBuf::from(home)
            .join("Library")
            .join("Application Support");
        return match browser {
            "edge" => Ok(root.join("Microsoft Edge")),
            "chrome" => Ok(root.join("Google").join("Chrome")),
            _ => Err(CosmicError::new(
                "INVALID_ARGUMENT",
                format!("不支持的浏览器：{browser}"),
            )),
        };
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let home = std::env::var_os("HOME")
            .ok_or_else(|| CosmicError::new("AUTH_BROWSER_READ_FAILED", "缺少 HOME 环境变量"))?;
        let root = PathBuf::from(home).join(".config");
        return match browser {
            "edge" => Ok(root.join("microsoft-edge")),
            "chrome" => Ok(root.join("google-chrome")),
            _ => Err(CosmicError::new(
                "INVALID_ARGUMENT",
                format!("不支持的浏览器：{browser}"),
            )),
        };
    }
}

fn find_cookie_db(user_data_dir: &Path) -> Option<PathBuf> {
    let mut candidates = vec![
        user_data_dir
            .join("Default")
            .join("Network")
            .join("Cookies"),
    ];
    if let Ok(entries) = fs::read_dir(user_data_dir) {
        let mut profiles: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("Profile"))
            })
            .collect();
        profiles.sort();
        for profile in profiles {
            candidates.push(profile.join("Network").join("Cookies"));
        }
    }
    candidates.into_iter().find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_domain_matching_handles_leading_dot_and_subdomains() {
        assert!(cookie_domain_matches(".example.com", "gateway.example.com"));
        assert!(cookie_domain_matches("example.com", "example.com"));
        assert!(cookie_domain_matches(
            "gateway.example.com",
            "gateway.example.com"
        ));
        assert!(!cookie_domain_matches("other.com", "example.com"));
        assert!(!cookie_domain_matches("notexample.com", "example.com"));
    }

    #[test]
    fn chromium_expiry_conversion() {
        assert_eq!(chromium_expiry_to_unix(0), None);
        // 1601-01-01 + 11_644_473_600 秒 = 1970-01-01
        assert_eq!(chromium_expiry_to_unix(11_644_473_600 * 1_000_000), Some(0));
    }
}
