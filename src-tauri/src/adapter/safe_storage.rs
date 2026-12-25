//! Chromium / Electron `safeStorage` 的 macOS `v10` 信封加解密。
//!
//! 豆包工作与码道 CodeArts 都是 Electron 客户端：登录态被 `safeStorage`
//! 加密后存进本地文件（豆包：`Default/Cookies` 的 `encrypted_value`；
//! 码道：`secretStorage/<sha256(key)>.enc`）。要让「不依赖整份 profile 快照」
//! 的切号成立，就必须能**双向**处理这层信封：
//!
//! * 密钥：Keychain 条目 `<AppName> Safe Storage` 的密码；
//! * 派生：`PBKDF2-HMAC-SHA1(password, "saltysalt", 1003, 16)`；
//! * 加密：AES-128-CBC + 16 个空格 IV + PKCS#7，密文前加 `v10` 魔数。
//!
//! 2024 年之后的 Chromium 在 cookie 值前额外拼了 `SHA256(host_key)`（域名绑定），
//! 由调用方自行处理前缀，本模块只负责信封本身。
//!
//! 仅 macOS 实现：Windows 的 `safeStorage` 走 DPAPI（新版还叠加 App-Bound
//! 密钥），无法在无客户端身份的情况下复现，调用方必须在非 macOS 上返回
//! 「不支持」而不是静默失败。

use crate::adapter::AdapterError;
use crate::domain::UnifiedErrorCode;

pub(crate) const SAFE_STORAGE_SALT: &[u8] = b"saltysalt";
pub(crate) const SAFE_STORAGE_ITERATIONS: u32 = 1003;
pub(crate) const SAFE_STORAGE_KEY_LEN: usize = 16;
pub(crate) const SAFE_STORAGE_IV: [u8; 16] = [b' '; 16];

#[cfg(not(target_os = "macos"))]
fn unsupported_platform() -> AdapterError {
    AdapterError::Unified {
        code: UnifiedErrorCode::UnsupportedCapability,
        message: "ERR_SAFE_STORAGE_UNSUPPORTED".into(),
    }
}

/// 从 Keychain 读取 `<AppName> Safe Storage` 的密码。
///
/// 走 `/usr/bin/security` 子进程：这条命令在需要授权时会弹系统密码框，
/// **用户不点它就永远不返回**。所以必须带上限——早期实现直接 `Command::output()`
/// 等待，实测本机每次要卡 ~10s，最坏情况（钥匙串被锁 / 弹窗没人理）会把
/// 「导入账号 / 切号」这条路径的线程永久挂住。
#[cfg(target_os = "macos")]
pub(crate) fn macos_safe_storage_password(app_name: &str) -> Result<String, AdapterError> {
    // 单测不碰真实钥匙串：既避免每次跑套件都等系统授权（实测 ~10s/次），
    // 也让用例不依赖本机是否装过豆包/码道。
    #[cfg(test)]
    {
        let _ = app_name;
        Ok("qwitch-test-safe-storage".to_string())
    }

    #[cfg(not(test))]
    {
        use std::process::Command;
        use std::time::Duration;

        // 授权弹窗要留出用户输入密码的时间；超时即强杀，绝不让线程无限等待
        const LOOKUP_TIMEOUT: Duration = Duration::from_secs(15);
        let service = format!("{app_name} Safe Storage");
        let mut cmd = Command::new("/usr/bin/security");
        cmd.args([
            "find-generic-password",
            "-s",
            &service,
            "-a",
            app_name,
            "-w",
        ]);
        let output =
            crate::platform::run_command_with_timeout(cmd, LOOKUP_TIMEOUT).map_err(|e| {
                AdapterError::Unified {
                    code: UnifiedErrorCode::InternalError,
                    message: if e.kind() == std::io::ErrorKind::TimedOut {
                        format!("ERR_SAFE_STORAGE_KEYCHAIN_TIMEOUT|{service}")
                    } else {
                        format!("ERR_SAFE_STORAGE_KEYCHAIN_READ_FAILED|{e}")
                    },
                }
            })?;
        if !output.status.success() {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: format!("ERR_SAFE_STORAGE_KEYCHAIN_DENIED|{service}"),
            });
        }
        let pw = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if pw.is_empty() {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: format!("ERR_SAFE_STORAGE_KEYCHAIN_EMPTY|{service}"),
            });
        }
        Ok(pw)
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn macos_safe_storage_password(_app_name: &str) -> Result<String, AdapterError> {
    Err(unsupported_platform())
}

/// 解密 `v10` 信封（自动剥离 `v10` 前缀）。
pub(crate) fn decrypt_safe_storage(
    payload: &[u8],
    password: &str,
    context: &str,
) -> Result<Vec<u8>, AdapterError> {
    use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};

    let body = if payload.len() > 3 && &payload[..3] == b"v10" {
        &payload[3..]
    } else {
        payload
    };
    if body.is_empty() {
        return Err(AdapterError::Unified {
            code: UnifiedErrorCode::InvalidCredential,
            message: format!("ERR_SAFE_STORAGE_CREDENTIAL_EMPTY|{context}"),
        });
    }

    let mut key = zeroize::Zeroizing::new([0u8; SAFE_STORAGE_KEY_LEN]);
    pbkdf2_hmac_sha1(
        password.as_bytes(),
        SAFE_STORAGE_SALT,
        SAFE_STORAGE_ITERATIONS,
        &mut *key,
    );

    type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;
    let mut buf = zeroize::Zeroizing::new(body.to_vec());
    let plain = Aes128CbcDec::new((&*key).into(), &SAFE_STORAGE_IV.into())
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .map_err(|_| AdapterError::Unified {
            code: UnifiedErrorCode::InvalidCredential,
            message: format!("ERR_SAFE_STORAGE_DECRYPT_FAILED|{context}"),
        })?;
    Ok(plain.to_vec())
}

/// 加密成 `v10` 信封：`b"v10" + AES-128-CBC(PKCS#7)`。
pub(crate) fn encrypt_safe_storage(
    plain: &[u8],
    password: &str,
    context: &str,
) -> Result<Vec<u8>, AdapterError> {
    use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};

    if plain.is_empty() {
        return Err(AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_SAFE_STORAGE_PLAINTEXT_EMPTY|{context}"),
        });
    }

    let mut key = zeroize::Zeroizing::new([0u8; SAFE_STORAGE_KEY_LEN]);
    pbkdf2_hmac_sha1(
        password.as_bytes(),
        SAFE_STORAGE_SALT,
        SAFE_STORAGE_ITERATIONS,
        &mut *key,
    );

    type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;
    let cipher = Aes128CbcEnc::new((&*key).into(), &SAFE_STORAGE_IV.into());
    let mut out = cipher.encrypt_padded_vec_mut::<Pkcs7>(plain);

    let mut envelope = Vec::with_capacity(out.len() + 3);
    envelope.extend_from_slice(b"v10");
    envelope.append(&mut out);
    Ok(envelope)
}

/// PBKDF2-HMAC-SHA1（Chromium safeStorage 的密钥派生）。
fn pbkdf2_hmac_sha1(password: &[u8], salt: &[u8], iterations: u32, out: &mut [u8]) {
    use hmac::{Hmac, Mac};
    use sha1::Sha1;

    let mut block_index: u32 = 1;
    let mut filled = 0usize;
    while filled < out.len() {
        let mut mac =
            <Hmac<Sha1> as Mac>::new_from_slice(password).expect("HMAC accepts keys of any length");
        mac.update(salt);
        mac.update(&block_index.to_be_bytes());
        let mut u = mac.finalize().into_bytes();
        let mut acc = u;
        for _ in 1..iterations {
            let mut mac = <Hmac<Sha1> as Mac>::new_from_slice(password)
                .expect("HMAC accepts keys of any length");
            mac.update(&u);
            u = mac.finalize().into_bytes();
            for (a, b) in acc.iter_mut().zip(u.iter()) {
                *a ^= b;
            }
        }
        let take = (out.len() - filled).min(acc.len());
        out[filled..filled + take].copy_from_slice(&acc[..take]);
        filled += take;
        block_index += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pbkdf2_matches_known_vector() {
        // RFC 6070 的一轮用例（salt="salt", password="password", dkLen=20）
        let mut out = [0u8; 20];
        pbkdf2_hmac_sha1(b"password", b"salt", 1, &mut out);
        assert_eq!(hex::encode(out), "0c60c80f961f0e71f3a9b524af6012062fe037a6");
    }

    #[test]
    fn encrypt_then_decrypt_roundtrip() {
        let plain = b"{\"session\":{\"accessKey\":\"AK\"}}";
        let env = encrypt_safe_storage(plain, "pw-123", "test").expect("encrypt");
        assert_eq!(&env[..3], b"v10");
        let back = decrypt_safe_storage(&env, "pw-123", "test").expect("decrypt");
        assert_eq!(back, plain);
    }

    #[test]
    fn decrypt_rejects_wrong_password() {
        let env = encrypt_safe_storage(b"secret", "right", "test").expect("encrypt");
        assert!(decrypt_safe_storage(&env, "wrong", "test").is_err());
    }
}
