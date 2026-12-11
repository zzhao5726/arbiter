//! `Argon2id` + `AES-256-GCM` E2EE 加解密信封（`design.md` §4.6）。
//!
//! 主密钥由用户主密码经 `Argon2id`（`m_cost=65536 KiB, t_cost=3, p_cost=1`）
//! 与随机 16B `salt` 派生 256-bit；每个条目独立随机 12B `nonce` 加密，
//! 信封公开 `item_sha256`（明文哈希，供增量去重与三路比较）及更新时间；两者均由 GCM 认证。

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use argon2::{Algorithm, Argon2, Block, Params, Version};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use rand::RngCore;
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

pub const ENVELOPE_VERSION: u32 = 1;
pub const KDF_NAME: &str = "argon2id";
pub const CIPHER_NAME: &str = "aes-256-gcm";
pub const SALT_LEN: usize = 16;
pub const NONCE_LEN: usize = 12;
pub const KEY_LEN: usize = 32;

/// Argon2id 参数（`design.md` §4.6 固定值：`m_cost=65536 KiB, t_cost=3, p_cost=1`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct KdfParams {
    pub m_cost: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

impl KdfParams {
    pub const DEFAULT: Self = Self {
        m_cost: 65536,
        t_cost: 3,
        p_cost: 1,
    };
}

impl Default for KdfParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 信封加解密错误。
#[derive(Debug)]
pub enum EnvelopeError {
    Kdf(argon2::Error),
    Encrypt(aes_gcm::Error),
    Decrypt(aes_gcm::Error),
    Decode(base64::DecodeError),
    Serde(serde_json::Error),
    /// 远端信封字段非法（版本 / `kdf` / `cipher` / 参数 / nonce 长度不符）
    InvalidEnvelope(&'static str),
    /// 信封 `salt` 与当前主密钥派生 `salt` 不一致
    SaltMismatch,
}

impl From<base64::DecodeError> for EnvelopeError {
    fn from(e: base64::DecodeError) -> Self {
        Self::Decode(e)
    }
}

impl std::fmt::Display for EnvelopeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Kdf(e) => write!(f, "Argon2id 派生失败: {e}"),
            Self::Encrypt(e) => write!(f, "AES-256-GCM 加密失败: {e}"),
            Self::Decrypt(e) => write!(f, "AES-256-GCM 解密失败: {e}"),
            Self::Decode(e) => write!(f, "Base64 解码失败: {e}"),
            Self::Serde(e) => write!(f, "信封 JSON 序列化失败: {e}"),
            Self::InvalidEnvelope(why) => write!(f, "非法 E2EE 信封: {why}"),
            Self::SaltMismatch => write!(f, "信封 salt 与当前主密钥不一致"),
        }
    }
}

impl std::error::Error for EnvelopeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Decode(e) => Some(e),
            Self::Serde(e) => Some(e),
            _ => None,
        }
    }
}

/// 明文哈希（SHA-256 hex），用于增量去重与三路比较。
pub fn item_sha256_hex(plaintext: &[u8]) -> String {
    let digest = Sha256::digest(plaintext);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

// v1 AAD: 域标记 || 64 字节小写 SHA-256 hex || 8 字节大端 UNIX 时间戳。
// 与 JSON 的字段顺序、空白及数字的文本表示无关。
const AAD_DOMAIN: &[u8] = b"arbiter-sync/envelope/v1\0";
const HASH_HEX_LEN: usize = 64;

fn envelope_aad(
    item_sha256: &str,
    updated_at_unix: u64,
) -> Result<[u8; AAD_DOMAIN.len() + HASH_HEX_LEN + 8], EnvelopeError> {
    let hash = item_sha256.as_bytes();
    if hash.len() != HASH_HEX_LEN || !hash.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(EnvelopeError::InvalidEnvelope(
            "item_sha256 不是小写 SHA-256 hex",
        ));
    }
    let mut aad = [0; AAD_DOMAIN.len() + HASH_HEX_LEN + 8];
    let (domain, rest) = aad.split_at_mut(AAD_DOMAIN.len());
    let (hash_field, time_field) = rest.split_at_mut(HASH_HEX_LEN);
    domain.copy_from_slice(AAD_DOMAIN);
    hash_field.copy_from_slice(hash);
    time_field.copy_from_slice(&updated_at_unix.to_be_bytes());
    Ok(aad)
}

/// Argon2id 派生出的 256-bit 主密钥。直接写入堆上的清零缓冲区，移动对象不复制密钥字节。
pub struct MasterKey {
    bytes: Box<Zeroizing<[u8; KEY_LEN]>>,
}

impl MasterKey {
    /// 显式借用秘密字节（例如写入系统钥匙串），调用方不得记录或无保护地复制。
    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.bytes
    }
}

impl std::fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MasterKey([REDACTED])")
    }
}

/// 会话密码机：持有派生主密钥与 `salt`，供 10.2 后端与 10.3 合并引擎直接调用。
pub struct E2eeCipher {
    key: MasterKey,
    salt: [u8; SALT_LEN],
    peers: Option<PeerSalts>,
}

struct PeerSalts {
    password: Zeroizing<Vec<u8>>,
    keys: std::cell::RefCell<std::collections::BTreeMap<[u8; SALT_LEN], E2eeCipher>>,
}

impl std::fmt::Debug for E2eeCipher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("E2eeCipher").finish_non_exhaustive()
    }
}

impl E2eeCipher {
    /// 生成随机 16B `salt`（首次开启同步时调用一次，持久化至 `sync/config.json`）。
    pub fn generate_salt() -> [u8; SALT_LEN] {
        let mut salt = [0u8; SALT_LEN];
        rand::rngs::OsRng.fill_bytes(&mut salt);
        salt
    }

    /// 以主密码 + `salt` 派生主密钥（Argon2id，约 64MiB / 3 轮）。
    pub fn derive(password: impl AsRef<[u8]>, salt: [u8; SALT_LEN]) -> Result<Self, EnvelopeError> {
        let params = Params::new(
            KdfParams::DEFAULT.m_cost,
            KdfParams::DEFAULT.t_cost,
            KdfParams::DEFAULT.p_cost,
            Some(KEY_LEN),
        )
        .map_err(EnvelopeError::Kdf)?;
        let mut blocks = Zeroizing::new(vec![Block::default(); params.block_count()]);
        let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
        let mut bytes = Box::new(Zeroizing::new([0u8; KEY_LEN]));
        argon2
            .hash_password_into_with_memory(
                password.as_ref(),
                &salt,
                &mut bytes[..],
                &mut blocks[..],
            )
            .map_err(EnvelopeError::Kdf)?;
        Ok(Self {
            key: MasterKey { bytes },
            salt,
            peers: None,
        })
    }

    /// 分片首次并发创建时各自使用随机盐；认证通过的同密码信封可跨设备读取。
    pub(crate) fn derive_sharded(
        password: &[u8],
        salt: [u8; SALT_LEN],
    ) -> Result<Self, EnvelopeError> {
        let mut cipher = Self::derive(password, salt)?;
        cipher.peers = Some(PeerSalts {
            password: Zeroizing::new(password.to_vec()),
            keys: Default::default(),
        });
        Ok(cipher)
    }

    pub fn salt(&self) -> [u8; SALT_LEN] {
        self.salt
    }

    pub fn salt_b64(&self) -> String {
        B64.encode(self.salt)
    }

    /// 不向冲突 UI 或备份文件名暴露可用于猜测载荷的明文哈希。
    pub(crate) fn conflict_tag(&self, input: &[u8]) -> [u8; 32] {
        use hmac::{Hmac, Mac};
        let mut mac = <Hmac<sha2::Sha256> as Mac>::new_from_slice(self.key.as_bytes())
            .expect("HMAC accepts a 32-byte key");
        mac.update(b"arbiter-sync/conflict/v1\0");
        mac.update(input);
        mac.finalize().into_bytes().into()
    }

    /// 加密明文为自描述信封（每条目独立随机 12B `nonce`）。
    /// 同步文件须先经 [`crate::filter::read_syncable_file`] 过滤。
    pub fn encrypt(
        &self,
        plaintext: &[u8],
        updated_at_unix: u64,
    ) -> Result<CryptoEnvelope, EnvelopeError> {
        let item_sha256 = item_sha256_hex(plaintext);
        let aad = envelope_aad(&item_sha256, updated_at_unix)?;
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(self.key.as_bytes()));
        let mut nonce_bytes = [0u8; NONCE_LEN];
        rand::rngs::OsRng.fill_bytes(&mut nonce_bytes);
        let ciphertext = cipher
            .encrypt(
                Nonce::from_slice(&nonce_bytes),
                Payload {
                    msg: plaintext,
                    aad: &aad,
                },
            )
            .map_err(EnvelopeError::Encrypt)?;
        Ok(CryptoEnvelope {
            version: ENVELOPE_VERSION,
            kdf: KDF_NAME.to_string(),
            salt_b64: self.salt_b64(),
            params: KdfParams::DEFAULT,
            cipher: CIPHER_NAME.to_string(),
            nonce_b64: B64.encode(nonce_bytes),
            ciphertext_b64: B64.encode(ciphertext),
            item_sha256,
            updated_at_unix,
        })
    }

    /// 解密并认证信封；成功后上层才可使用 `item_sha256` 和 `updated_at_unix` 合并。
    /// 不接受旧的未认证元数据信封；任何校验失败均须中止合并。
    pub fn decrypt(&self, envelope: &CryptoEnvelope) -> Result<Vec<u8>, EnvelopeError> {
        if envelope.version != ENVELOPE_VERSION {
            return Err(EnvelopeError::InvalidEnvelope("版本不支持"));
        }
        if envelope.kdf != KDF_NAME {
            return Err(EnvelopeError::InvalidEnvelope("kdf 非 argon2id"));
        }
        if envelope.cipher != CIPHER_NAME {
            return Err(EnvelopeError::InvalidEnvelope("cipher 非 aes-256-gcm"));
        }
        if envelope.params != KdfParams::DEFAULT {
            return Err(EnvelopeError::InvalidEnvelope("kdf 参数不符"));
        }
        let salt = envelope.salt()?;
        if salt != self.salt {
            let Some(peers) = &self.peers else {
                return Err(EnvelopeError::SaltMismatch);
            };
            let mut keys = peers.keys.borrow_mut();
            if let Some(cipher) = keys.get(&salt) {
                return cipher.decrypt(envelope);
            }
            let cipher = Self::derive(&*peers.password, salt)?;
            let plaintext = cipher.decrypt(envelope)?;
            keys.insert(salt, cipher);
            return Ok(plaintext);
        }
        let nonce = B64.decode(&envelope.nonce_b64)?;
        if nonce.len() != NONCE_LEN {
            return Err(EnvelopeError::InvalidEnvelope("nonce 长度非法"));
        }
        let aad = envelope_aad(&envelope.item_sha256, envelope.updated_at_unix)?;
        let ciphertext = B64.decode(&envelope.ciphertext_b64)?;
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(self.key.as_bytes()));
        let mut plaintext = cipher
            .decrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: &ciphertext,
                    aad: &aad,
                },
            )
            .map_err(EnvelopeError::Decrypt)?;
        if item_sha256_hex(&plaintext) != envelope.item_sha256 {
            plaintext.zeroize();
            return Err(EnvelopeError::InvalidEnvelope("item_sha256 与解密明文不符"));
        }
        Ok(plaintext)
    }

    /// 序列化为 JSON 后加密。
    pub fn encrypt_json<T: serde::Serialize>(
        &self,
        value: &T,
        updated_at_unix: u64,
    ) -> Result<CryptoEnvelope, EnvelopeError> {
        let plaintext = Zeroizing::new(serde_json::to_vec(value).map_err(EnvelopeError::Serde)?);
        self.encrypt(&plaintext, updated_at_unix)
    }

    /// 解密并反序列化为 JSON 类型。
    pub fn decrypt_json<T: serde::de::DeserializeOwned>(
        &self,
        envelope: &CryptoEnvelope,
    ) -> Result<T, EnvelopeError> {
        let plaintext = Zeroizing::new(self.decrypt(envelope)?);
        serde_json::from_slice(&plaintext).map_err(EnvelopeError::Serde)
    }
}

/// E2EE 信封（`design.md` §4.6 JSON 契约）。
/// 反序列化不代表认证成功；合并前必须通过 [`E2eeCipher::decrypt`]。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CryptoEnvelope {
    pub version: u32,
    pub kdf: String,
    pub salt_b64: String,
    pub params: KdfParams,
    pub cipher: String,
    pub nonce_b64: String,
    pub ciphertext_b64: String,
    pub item_sha256: String,
    pub updated_at_unix: u64,
}

impl CryptoEnvelope {
    /// 从包头提取派生盐；它在解密认证完成之前不能代表可信的同步配置。
    pub fn salt(&self) -> Result<[u8; SALT_LEN], EnvelopeError> {
        B64.decode(&self.salt_b64)?
            .try_into()
            .map_err(|_| EnvelopeError::InvalidEnvelope("salt 长度非法"))
    }
}
