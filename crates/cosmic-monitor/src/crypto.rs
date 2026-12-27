//! Monitor Eye 的 RSA-OAEP/SHA-1 密码加密。

use std::sync::LazyLock;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rand::distributions::{Alphanumeric, DistString};
use regex::Regex;
use rsa::Oaep;
use rsa::RsaPublicKey;
use rsa::pkcs1::DecodeRsaPublicKey;
use rsa::pkcs8::DecodePublicKey;
use sha1::Sha1;

static PEM_BEGIN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-----BEGIN[\w\s]*KEY-----").expect("valid PEM begin regex"));
static PEM_END_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-----END[\w\s]*KEY-----").expect("valid PEM end regex"));

/// 生成验证码接口使用的随机 key。
pub fn random_key(len: usize) -> String {
    let mut rng = rand::thread_rng();
    Alphanumeric.sample_string(&mut rng, len)
}

/// 清洗并解码服务端返回的公钥（支持 PEM、裸 DER Base64、URL-safe 与缺失 padding）。
pub fn decode_public_key_bytes(public_key: &str) -> Result<Vec<u8>, String> {
    let without_begin = PEM_BEGIN_RE.replace_all(public_key, "");
    let without_end = PEM_END_RE.replace_all(&without_begin, "");
    let compact: String = without_end
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    let mut standard = compact.replace('-', "+").replace('_', "/");
    while !standard.len().is_multiple_of(4) {
        standard.push('=');
    }
    STANDARD
        .decode(standard.as_bytes())
        .map_err(|_| "公钥 Base64 解码失败".to_string())
}

/// 解析 RSA 公钥（优先 SPKI DER，兼容 PKCS#1 DER）。
pub fn parse_public_key(public_key: &str) -> Result<RsaPublicKey, String> {
    let der = decode_public_key_bytes(public_key)?;
    RsaPublicKey::from_public_key_der(&der)
        .or_else(|_| RsaPublicKey::from_pkcs1_der(&der))
        .map_err(|_| "RSA 公钥解析失败".to_string())
}

/// 使用 RSA-OAEP（摘要与 MGF1 均为 SHA-1，label 为空）加密密码并返回 Base64。
pub fn encrypt_password(public_key: &str, password: &str) -> Result<String, String> {
    let key = parse_public_key(public_key)?;
    encrypt_password_with_key(&key, password)
}

/// 使用已解析公钥加密密码并返回 Base64。
pub fn encrypt_password_with_key(key: &RsaPublicKey, password: &str) -> Result<String, String> {
    let padding = Oaep::new::<Sha1>();
    let mut rng = rand::thread_rng();
    let ciphertext = key
        .encrypt(&mut rng, padding, password.as_bytes())
        .map_err(|_| "RSA 加密失败".to_string())?;
    Ok(STANDARD.encode(ciphertext))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsa::pkcs8::EncodePublicKey;
    use rsa::{RsaPrivateKey, traits::PublicKeyParts};

    fn test_keypair() -> (RsaPrivateKey, String) {
        let mut rng = rand::thread_rng();
        let private = RsaPrivateKey::new(&mut rng, 1024).expect("generate test key");
        let public = RsaPublicKey::from(&private);
        let der = public.to_public_key_der().expect("encode public key");
        (private, STANDARD.encode(der.as_bytes()))
    }

    #[test]
    fn rsa_oaep_sha1_cross_validates_with_private_key() {
        let (private, public_b64) = test_keypair();
        assert_eq!(private.size() * 8, 1024);
        let ciphertext_b64 = encrypt_password(&public_b64, "Kingdee@2023n").expect("encrypt");
        let ciphertext = STANDARD.decode(ciphertext_b64).expect("decode ciphertext");
        let plaintext = private
            .decrypt(Oaep::new::<Sha1>(), &ciphertext)
            .expect("decrypt");
        assert_eq!(String::from_utf8(plaintext).expect("utf8"), "Kingdee@2023n");
    }

    #[test]
    fn public_key_cleaning_supports_pem_urlsafe_and_missing_padding() {
        let (private, public_b64) = test_keypair();
        let pem = format!(
            "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
            public_b64
                .as_bytes()
                .chunks(64)
                .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
                .collect::<Vec<_>>()
                .join("\n")
        );
        let urlsafe = public_b64
            .replace('+', "-")
            .replace('/', "_")
            .trim_end_matches('=')
            .to_string();
        for variant in [public_b64.clone(), pem, urlsafe] {
            let ciphertext_b64 = encrypt_password(&variant, "p@ssw0rd").expect("encrypt");
            let ciphertext = STANDARD.decode(ciphertext_b64).expect("decode ciphertext");
            let plaintext = private
                .decrypt(Oaep::new::<Sha1>(), &ciphertext)
                .expect("decrypt");
            assert_eq!(String::from_utf8(plaintext).expect("utf8"), "p@ssw0rd");
        }
    }

    #[test]
    fn invalid_public_key_is_rejected() {
        assert!(parse_public_key("not-a-key").is_err());
        assert!(parse_public_key("").is_err());
    }

    #[test]
    fn random_key_is_alphanumeric_and_16_chars() {
        let key = random_key(16);
        assert_eq!(key.len(), 16);
        assert!(key.chars().all(|ch| ch.is_ascii_alphanumeric()));
        assert_ne!(key, random_key(16));
    }
}
