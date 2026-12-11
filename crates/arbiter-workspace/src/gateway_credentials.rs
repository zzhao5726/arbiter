//! 网关和 E2EE 导入共用的本机凭据写盘边界。

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit, Payload},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rand::{RngCore, rngs::OsRng};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

pub const RELATIVE_PATH: &str = "gateway/credentials.json";
pub const CONFIG_PATH: &str = "gateway/config.json";
pub const MAX_PLAINTEXT_BYTES: usize = 1024 * 1024;
const FORMAT: &str = "arbiter-gateway-credentials-v1";
const KEY_FILE: &str = "credentials.key";

#[derive(Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Credentials {
    pub api_keys: BTreeMap<String, String>,
}

#[derive(Deserialize, Serialize)]
struct Envelope {
    format: String,
    nonce: [u8; 12],
    ciphertext: String,
}

pub struct WriteLock {
    directory: PathBuf,
    _file: File,
}

pub fn ensure_directory(home: &Path) -> io::Result<PathBuf> {
    let directory = home.join("gateway");
    if let Err(error) = check_directory(&directory) {
        if error.kind() != io::ErrorKind::NotFound {
            return Err(error);
        }
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(&directory)?;
        check_directory(&directory)?;
    }
    Ok(directory)
}

pub fn lock(home: &Path) -> io::Result<WriteLock> {
    let directory = ensure_directory(home)?;
    let file = open_private(
        &directory.join("credentials.lock"),
        OpenOptions::new().read(true).write(true).create(true),
    )?;
    file.lock()?;
    Ok(WriteLock {
        directory,
        _file: file,
    })
}

fn check_directory(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() {
        return Err(io::Error::other("网关凭据目录必须是常规目录"));
    }
    check_permissions(&metadata)
}

fn check_permissions(metadata: &fs::Metadata) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.mode() & 0o077 != 0 || metadata.uid() != unsafe { libc::geteuid() } {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "网关凭据文件或目录的属主和权限不安全",
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = metadata;
    Ok(())
}

fn open_private(path: &Path, options: &mut OpenOptions) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(not(unix))]
    if fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_symlink()) {
        return Err(io::Error::other("网关凭据文件禁止使用符号链接"));
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other("网关凭据文件必须是常规文件"));
    }
    check_permissions(&metadata)?;
    Ok(file)
}

fn load_key(directory: &Path) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut key = Zeroizing::new(Vec::with_capacity(33));
    open_private(&directory.join(KEY_FILE), OpenOptions::new().read(true))?
        .take(33)
        .read_to_end(&mut key)?;
    if key.len() != 32 {
        return Err(io::Error::other("网关本机凭据密钥长度无效"));
    }
    Ok(key)
}

fn cipher(key: &[u8]) -> io::Result<Aes256Gcm> {
    Aes256Gcm::new_from_slice(key).map_err(|error| io::Error::other(error.to_string()))
}

impl WriteLock {
    pub fn seal(&self, plaintext: &[u8]) -> io::Result<Vec<u8>> {
        let key = match load_key(&self.directory) {
            Ok(key) => key,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let mut key = Zeroizing::new(vec![0; 32]);
                OsRng.try_fill_bytes(&mut key).map_err(io::Error::other)?;
                crate::atomic_write_bytes(&self.directory.join(KEY_FILE), &key, true)
                    .map_err(io::Error::other)?;
                key
            }
            Err(error) => return Err(error),
        };
        let mut nonce = [0; 12];
        OsRng.try_fill_bytes(&mut nonce).map_err(io::Error::other)?;
        let ciphertext = cipher(&key)?
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad: FORMAT.as_bytes(),
                },
            )
            .map_err(|error| io::Error::other(format!("网关凭据加密失败：{error}")))?;
        Ok(serde_json::to_vec(&Envelope {
            format: FORMAT.to_owned(),
            nonce,
            ciphertext: STANDARD.encode(ciphertext),
        })?)
    }
}

pub fn open(home: &Path, bytes: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
    let value: serde_json::Value = serde_json::from_slice(bytes)?;
    if value.get("format").is_none() {
        // 旧版凭据文件在下一次写入时升级。
        return Ok(Zeroizing::new(bytes.to_vec()));
    }
    let envelope: Envelope =
        serde_json::from_value(value).map_err(|_| io::Error::other("网关凭据加密信封结构无效"))?;
    if envelope.format != FORMAT {
        return Err(io::Error::other("网关凭据加密格式未知"));
    }
    let directory = home.join("gateway");
    check_directory(&directory)?;
    let key = load_key(&directory)?;
    let ciphertext = STANDARD
        .decode(envelope.ciphertext)
        .map_err(io::Error::other)?;
    cipher(&key)?
        .decrypt(
            Nonce::from_slice(&envelope.nonce),
            Payload {
                msg: &ciphertext,
                aad: FORMAT.as_bytes(),
            },
        )
        .map(Zeroizing::new)
        .map_err(|error| io::Error::other(format!("网关凭据解密失败：{error}")))
}
