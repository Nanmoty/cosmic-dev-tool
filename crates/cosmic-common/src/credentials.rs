//! 加密凭据库：Windows 使用 DPAPI（CryptProtectData/CryptUnprotectData）加密，
//! 其他平台使用基于本机标识派生的流加密并限制文件权限（0600）。
//!
//! 凭据库文件位于 `<tool_dir>/db/auth-credentials.dat`，只保存加密后的密文，
//! 明文 Cookie / token 不写入配置、日志、输出 JSON 或异常堆栈。

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::json;
#[cfg(not(windows))]
use sha2::Sha256;

use crate::error::CosmicError;
use crate::utils::now_epoch_seconds;

/// 凭据库结构版本。
pub const CREDENTIAL_STORE_VERSION: u32 = 1;

/// 单个环境（凭据条目）的加密凭据。
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct EnvCredentials {
    /// 会话 Cookie 头值（`name=value; ...`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cookie: Option<String>,
    /// 外部应用令牌。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_token: Option<String>,
    /// 缓存的应用访问令牌。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
    /// 会话 Cookie 过期时间（Unix 秒）；未知为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cookie_expires_at: Option<i64>,
    /// 访问令牌过期时间（Unix 秒）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_expires_at: Option<i64>,
    /// 绑定域名 origin（仅同源生效）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// 最近更新时间（Unix 秒）。
    #[serde(default)]
    pub updated_at: i64,
}

impl EnvCredentials {
    /// 是否没有任何凭据内容。
    pub fn is_empty(&self) -> bool {
        self.cookie.is_none() && self.app_token.is_none() && self.access_token.is_none()
    }
}

/// 凭据库（条目键 → 凭据）。
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct CredentialStore {
    /// 版本号。
    #[serde(default)]
    pub version: u32,
    /// 条目集合。
    #[serde(default)]
    pub entries: BTreeMap<String, EnvCredentials>,
}

impl CredentialStore {
    /// 读取条目。
    pub fn entry(&self, key: &str) -> Option<&EnvCredentials> {
        self.entries.get(key)
    }

    /// 写入条目（自动更新 updated_at）。
    pub fn set_entry(&mut self, key: &str, mut value: EnvCredentials) {
        value.updated_at = now_epoch_seconds();
        self.version = CREDENTIAL_STORE_VERSION;
        self.entries.insert(key.to_string(), value);
    }

    /// 删除条目；返回是否存在。
    pub fn remove_entry(&mut self, key: &str) -> bool {
        self.entries.remove(key).is_some()
    }
}

/// 凭据库文件路径。
pub fn credentials_path(tool_dir: &Path) -> PathBuf {
    tool_dir.join("db").join("auth-credentials.dat")
}

/// 落盘信封。
#[derive(Serialize, Deserialize)]
struct SealedBlob {
    version: u32,
    alg: String,
    data: String,
}

/// 加密任意明文并返回可直接写入文件的 JSON 字节。
pub fn seal_bytes(tool_dir: &Path, plaintext: &[u8]) -> Result<Vec<u8>, CosmicError> {
    ensure_secure_dir(tool_dir)?;
    let (alg, sealed) = protect(plaintext)?;
    let blob = SealedBlob {
        version: CREDENTIAL_STORE_VERSION,
        alg,
        data: STANDARD.encode(sealed),
    };
    let mut bytes = serde_json::to_vec_pretty(&blob).map_err(|err| {
        CosmicError::new(
            "AUTH_STORE_WRITE_FAILED",
            format!("序列化凭据密文失败：{err}"),
        )
    })?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// 解密由 [`seal_bytes`] 生成的文件内容。
pub fn open_bytes(bytes: &[u8]) -> Result<Vec<u8>, CosmicError> {
    let trimmed = crate::fsutil::strip_utf8_bom(bytes);
    let blob: SealedBlob = serde_json::from_slice(trimmed).map_err(|_| {
        CosmicError::new(
            "AUTH_STORE_READ_FAILED",
            "凭据库格式非法或已损坏，请重新导入会话 Cookie",
        )
    })?;
    if blob.version != CREDENTIAL_STORE_VERSION {
        return Err(CosmicError::new(
            "AUTH_STORE_READ_FAILED",
            format!("凭据库版本不受支持：{}", blob.version),
        )
        .with_hint("运行 `auth clear` 后重新导入会话 Cookie。"));
    }
    let sealed = STANDARD
        .decode(blob.data.as_bytes())
        .map_err(|_| CosmicError::new("AUTH_STORE_READ_FAILED", "凭据库密文不是合法 Base64"))?;
    unprotect(&blob.alg, &sealed)
}

/// 加载凭据库；文件不存在时返回空库。
pub fn load_store(tool_dir: &Path) -> Result<CredentialStore, CosmicError> {
    let path = credentials_path(tool_dir);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CredentialStore::default());
        }
        Err(err) => {
            return Err(CosmicError::new(
                "AUTH_STORE_READ_FAILED",
                format!("读取凭据库失败 {}：{err}", path.display()),
            )
            .with_details(json!({ "path": path.display().to_string() })));
        }
    };
    let plaintext = open_bytes(&bytes)?;
    let mut store: CredentialStore = serde_json::from_slice(&plaintext).map_err(|_| {
        CosmicError::new(
            "AUTH_STORE_READ_FAILED",
            "凭据库明文结构非法，请运行 `auth clear` 后重新导入",
        )
    })?;
    if store.version == 0 {
        store.version = CREDENTIAL_STORE_VERSION;
    }
    Ok(store)
}

/// 原子保存凭据库（临时文件 + rename，仅当前用户可读写）。
pub fn save_store(tool_dir: &Path, store: &CredentialStore) -> Result<(), CosmicError> {
    ensure_secure_dir(tool_dir)?;
    let path = credentials_path(tool_dir);
    let plaintext = serde_json::to_vec(store).map_err(|err| {
        CosmicError::new(
            "AUTH_STORE_WRITE_FAILED",
            format!("序列化凭据库失败：{err}"),
        )
    })?;
    let sealed = seal_bytes(tool_dir, &plaintext)?;
    let dir = path
        .parent()
        .ok_or_else(|| CosmicError::internal("凭据库路径缺少父目录"))?;
    let temp_path = dir.join(format!(
        ".auth-credentials.tmp.{}.{}",
        std::process::id(),
        now_epoch_seconds()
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
        return Err(CosmicError::new(
            "AUTH_STORE_WRITE_FAILED",
            format!("写入凭据库临时文件失败 {}：{err}", temp_path.display()),
        ));
    }
    if let Err(_err) = fs::rename(&temp_path, &path) {
        let _ = fs::remove_file(&path);
        if let Err(retry_err) = fs::rename(&temp_path, &path) {
            let _ = fs::remove_file(&temp_path);
            return Err(CosmicError::new(
                "AUTH_STORE_WRITE_FAILED",
                format!("写入凭据库失败 {}：{retry_err}", path.display()),
            ));
        }
    }
    Ok(())
}

/// 删除凭据库文件；返回是否实际删除。
pub fn clear_store(tool_dir: &Path) -> Result<bool, CosmicError> {
    match fs::remove_file(credentials_path(tool_dir)) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(CosmicError::new(
            "AUTH_STORE_WRITE_FAILED",
            format!("删除凭据库失败：{err}"),
        )),
    }
}

fn ensure_secure_dir(tool_dir: &Path) -> Result<(), CosmicError> {
    let dir = tool_dir.join("db");
    fs::create_dir_all(&dir).map_err(|err| {
        CosmicError::new(
            "AUTH_STORE_WRITE_FAILED",
            format!("无法创建凭据库目录 {}：{err}", dir.display()),
        )
        .with_details(json!({ "path": dir.display().to_string() }))
    })?;
    Ok(())
}

/// 对 URL 中的代理凭据做脱敏（`http://user:pass@host` → `http://***@host`）。
pub fn mask_proxy_url(raw: &str) -> String {
    if let Ok(url) = reqwest::Url::parse(raw) {
        if url.username().is_empty() && url.password().is_none() {
            return url.to_string();
        }
        let host = url.host_str().unwrap_or("");
        let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
        return format!("{}://***@{}{}", url.scheme(), host, port);
    }
    // 无法解析时保守处理：遮蔽 `@` 之前的部分。
    match raw.rsplit_once('@') {
        Some((_, host)) => format!("***@{host}"),
        None => raw.to_string(),
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *const c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
        fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *const c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x01;

    pub fn protect(data: &[u8]) -> Result<Vec<u8>, String> {
        let input = DataBlob {
            cb_data: data.len() as u32,
            pb_data: data.as_ptr() as *mut u8,
        };
        let mut output = DataBlob {
            cb_data: 0,
            pb_data: std::ptr::null_mut(),
        };
        // SAFETY: 输入/输出缓冲区在调用期间有效，输出缓冲区由 LocalFree 释放。
        let ok = unsafe {
            CryptProtectData(
                &input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let result = if output.pb_data.is_null() || output.cb_data == 0 {
            Vec::new()
        } else {
            // SAFETY: 输出缓冲区长度由系统填充。
            unsafe { std::slice::from_raw_parts(output.pb_data, output.cb_data as usize) }.to_vec()
        };
        // SAFETY: output.pb_data 由 CryptProtectData 通过 LocalAlloc 分配。
        unsafe {
            LocalFree(output.pb_data as *mut c_void);
        }
        Ok(result)
    }

    pub fn unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
        let input = DataBlob {
            cb_data: data.len() as u32,
            pb_data: data.as_ptr() as *mut u8,
        };
        let mut output = DataBlob {
            cb_data: 0,
            pb_data: std::ptr::null_mut(),
        };
        // SAFETY: 输入/输出缓冲区在调用期间有效，输出缓冲区由 LocalFree 释放。
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let result = if output.pb_data.is_null() || output.cb_data == 0 {
            Vec::new()
        } else {
            // SAFETY: 输出缓冲区长度由系统填充。
            unsafe { std::slice::from_raw_parts(output.pb_data, output.cb_data as usize) }.to_vec()
        };
        // SAFETY: output.pb_data 由 CryptUnprotectData 通过 LocalAlloc 分配。
        unsafe {
            LocalFree(output.pb_data as *mut c_void);
        }
        Ok(result)
    }
}

#[cfg(windows)]
fn protect(data: &[u8]) -> Result<(String, Vec<u8>), CosmicError> {
    platform::protect(data)
        .map(|sealed| ("dpapi".to_string(), sealed))
        .map_err(|err| {
            CosmicError::new(
                "AUTH_STORE_WRITE_FAILED",
                format!("DPAPI 加密凭据失败：{err}"),
            )
        })
}

/// 使用 Windows DPAPI 解密（当前用户作用域）；仅用于凭据库与浏览器 Cookie 解密。
#[cfg(windows)]
pub fn dpapi_unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
    platform::unprotect(data)
}

#[cfg(windows)]
fn unprotect(alg: &str, data: &[u8]) -> Result<Vec<u8>, CosmicError> {
    if alg != "dpapi" {
        return Err(CosmicError::new(
            "AUTH_STORE_READ_FAILED",
            format!("凭据库加密算法不受支持：{alg}"),
        ));
    }
    platform::unprotect(data).map_err(|err| {
        CosmicError::new(
            "AUTH_STORE_READ_FAILED",
            format!("DPAPI 解密凭据失败（可能由其他用户或机器创建）：{err}"),
        )
        .with_hint("重新运行 `auth import-cookie --env <id> --stdin` 导入会话 Cookie。")
    })
}

#[cfg(not(windows))]
fn machine_key() -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"cosmic-dev-tool-credential-store-v1");
    if let Ok(machine_id) = fs::read("/etc/machine-id") {
        hasher.update(&machine_id);
    }
    if let Ok(user) = std::env::var("USER") {
        hasher.update(user.as_bytes());
    }
    hasher.finalize().into()
}

#[cfg(not(windows))]
fn xor_stream(data: &[u8], key: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut counter: u64 = 0;
    while out.len() < data.len() {
        let mut hasher = Sha256::new();
        hasher.update(key);
        hasher.update(counter.to_le_bytes());
        let block = hasher.finalize();
        let take = (data.len() - out.len()).min(block.len());
        for (index, byte) in data[out.len()..out.len() + take].iter().enumerate() {
            out.push(byte ^ block[index]);
        }
        counter += 1;
    }
    out
}

#[cfg(not(windows))]
fn protect(data: &[u8]) -> Result<(String, Vec<u8>), CosmicError> {
    let key = machine_key();
    Ok(("local-xor".to_string(), xor_stream(data, &key)))
}

#[cfg(not(windows))]
fn unprotect(alg: &str, data: &[u8]) -> Result<Vec<u8>, CosmicError> {
    if alg != "local-xor" {
        return Err(CosmicError::new(
            "AUTH_STORE_READ_FAILED",
            format!("凭据库加密算法不受支持：{alg}"),
        ));
    }
    let key = machine_key();
    Ok(xor_stream(data, &key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_roundtrip_and_remove() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut store = CredentialStore::default();
        store.set_entry(
            "demo:session",
            EnvCredentials {
                cookie: Some("KERPSESSIONIDdemo=secret".into()),
                ..Default::default()
            },
        );
        save_store(dir.path(), &store).expect("save");
        let raw = fs::read(credentials_path(dir.path())).expect("read file");
        let text = String::from_utf8_lossy(&raw);
        assert!(!text.contains("KERPSESSIONIDdemo=secret"));
        let loaded = load_store(dir.path()).expect("load");
        assert_eq!(
            loaded
                .entry("demo:session")
                .and_then(|e| e.cookie.as_deref()),
            Some("KERPSESSIONIDdemo=secret")
        );
        let mut loaded = loaded;
        assert!(loaded.remove_entry("demo:session"));
        save_store(dir.path(), &loaded).expect("save again");
        assert!(
            load_store(dir.path())
                .expect("load again")
                .entry("demo:session")
                .is_none()
        );
    }

    #[test]
    fn mask_proxy_hides_credentials() {
        assert_eq!(
            mask_proxy_url("http://user:pass@proxy.example:8080"),
            "http://***@proxy.example:8080"
        );
        assert_eq!(
            mask_proxy_url("http://127.0.0.1:8875"),
            "http://127.0.0.1:8875/"
        );
        assert_eq!(mask_proxy_url("not a url"), "not a url");
    }
}
