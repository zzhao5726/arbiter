use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::path::Path;
#[cfg(feature = "server")]
use std::path::PathBuf;

use anyhow::{Context, Result, bail, ensure};
use arbiter_workspace::atomic_write_bytes;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::{RngCore, rngs::OsRng};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use uuid::Uuid;

#[cfg(feature = "server")]
use crate::fs::ensure_dir;
use crate::fs::{check_dir, is_not_found, open_private, read_private};

const TOKEN_BYTES: usize = 32;
const ENCODED_TOKEN_LEN: usize = 43;
const TOKEN_INDEX_LIMIT: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scope {
    ModelInvoke,
    McpHub,
    Memory,
}

/// 只能从服务端令牌表取得已认证主体。HTTP 路径、请求头及请求体不提供这些授权字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenPrincipal {
    pub principal_id: String,
    pub scopes: Vec<Scope>,
    pub bound_agent: Option<String>,
    pub bound_project: Option<String>,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_instance_id: Option<Uuid>,
    #[serde(default)]
    pub allowed_mcp_servers: Vec<String>,
    #[serde(default)]
    pub allow_memory_global_write: bool,
}

#[cfg(feature = "server")]
impl TokenPrincipal {
    pub(crate) fn terminal_session_id(&self) -> Option<&str> {
        let workspace = self.workspace_id.as_deref()?;
        let (owner, rest) = self.principal_id.strip_prefix("pty-")?.split_once('/')?;
        let (_, session) = rest.split_once('/')?;
        (owner == workspace && !session.is_empty()).then_some(session)
    }
}

/// 不实现 Debug、Display 或序列化。调用方仅在传送凭据时显式取出明文。
pub struct SecretToken(String);

impl SecretToken {
    pub fn expose_secret(&self) -> &str {
        &self.0
    }

    fn generate() -> Result<Self> {
        let mut bytes = [0; TOKEN_BYTES];
        OsRng
            .try_fill_bytes(&mut bytes)
            .context("生成网关随机令牌失败")?;
        Ok(Self(URL_SAFE_NO_PAD.encode(bytes)))
    }

    fn digest(&self) -> String {
        token_digest(self.expose_secret())
    }
}

fn token_digest(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

fn valid_token_shape(token: &str) -> bool {
    token.len() == ENCODED_TOKEN_LEN
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TokenIndex {
    pub(crate) admin_token_sha256: String,
    scoped_tokens: HashMap<String, TokenPrincipal>,
}

impl TokenIndex {
    pub(crate) fn is_admin(&self, digest: &str) -> bool {
        self.admin_token_sha256
            .as_bytes()
            .ct_eq(digest.as_bytes())
            .into()
    }

    pub(crate) fn principal(&self, digest: &str) -> Option<&TokenPrincipal> {
        self.scoped_tokens.get(digest)
    }

    fn load(dir: &Path) -> Result<Self> {
        let bytes = read_private(&dir.join("tokens.json"), TOKEN_INDEX_LIMIT)?;
        // 不把解析器可能回显的文件内容带到日志或 HTTP 响应。
        let index: Self = serde_json::from_slice(&bytes).map_err(|err| {
            anyhow::anyhow!(
                "tokens.json 格式无效（行 {}，列 {}）",
                err.line(),
                err.column()
            )
        })?;
        let is_sha256_hex =
            |s: &str| s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        ensure!(
            is_sha256_hex(&index.admin_token_sha256)
                && !index.scoped_tokens.contains_key(&index.admin_token_sha256)
                && index.scoped_tokens.keys().all(|key| is_sha256_hex(key)),
            "tokens.json 的令牌摘要无效"
        );
        Ok(index)
    }

    fn save(&self, dir: &Path) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(self)?;
        ensure!(
            bytes.len() as u64 <= TOKEN_INDEX_LIMIT,
            "令牌索引超出大小限制"
        );
        atomic_write_bytes(&dir.join("tokens.json"), &bytes, true)
    }
}

pub(crate) fn bearer_digest(token: &str) -> Option<String> {
    valid_token_shape(token).then(|| token_digest(token))
}

fn credentials_lock(dir: &Path) -> Result<File> {
    let file = open_private(
        &dir.join("tokens.lock"),
        OpenOptions::new().read(true).write(true).create(true),
    )?;
    file.lock().context("锁定网关令牌文件")?;
    Ok(file)
}

fn load_admin(dir: &Path) -> Result<SecretToken> {
    let bytes = read_private(&dir.join("local-token"), ENCODED_TOKEN_LEN as u64)?;
    let token = String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("local-token 格式无效"))?;
    ensure!(valid_token_shape(&token), "local-token 格式无效");
    Ok(SecretToken(token))
}

fn read_scoped_cache(dir: &Path) -> Result<HashMap<String, String>> {
    match read_private(&dir.join("scoped-keys.json"), TOKEN_INDEX_LIMIT) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("scoped-keys.json 格式无效"))
        }
        Err(error) if is_not_found(&error) => Ok(HashMap::new()),
        Err(error) => Err(error),
    }
}

fn save_scoped_cache(dir: &Path, cache: &HashMap<String, String>) -> Result<()> {
    let bytes = serde_json::to_vec(cache)?;
    ensure!(
        bytes.len() as u64 <= TOKEN_INDEX_LIMIT,
        "作用域令牌缓存超出大小限制"
    );
    atomic_write_bytes(&dir.join("scoped-keys.json"), &bytes, true)
}

#[cfg(feature = "server")]
pub(crate) fn initialize(home: &Path) -> Result<(PathBuf, TokenIndex)> {
    let dir = home.join("gateway");
    ensure_dir(&dir, true)?;
    let _lock = credentials_lock(&dir)?;
    let existing_index = match TokenIndex::load(&dir) {
        Ok(index) => Some(index),
        Err(err) if is_not_found(&err) => None,
        Err(err) => return Err(err),
    };
    let admin = match load_admin(&dir) {
        Ok(admin) => admin,
        Err(err) if is_not_found(&err) && existing_index.is_none() => {
            let admin = SecretToken::generate()?;
            atomic_write_bytes(
                &dir.join("local-token"),
                admin.expose_secret().as_bytes(),
                true,
            )?;
            admin
        }
        Err(err) => return Err(err.context("不能读取已有的 Admin Control Token")),
    };
    let digest = admin.digest();
    let index = match existing_index {
        Some(index) => {
            ensure!(
                index.is_admin(&digest),
                "local-token 和 tokens.json 的 Admin 摘要不一致"
            );
            index
        }
        None => {
            // 如果在首次写入两份文件之间退出，重用已落盘的 Admin 密钥。
            let index = TokenIndex {
                admin_token_sha256: digest,
                scoped_tokens: HashMap::new(),
            };
            index.save(&dir)?;
            index
        }
    };
    Ok((dir, index))
}

#[cfg(feature = "server")]
pub(crate) fn reload(dir: &Path, running_admin_digest: &str) -> Result<TokenIndex> {
    check_dir(dir, true)?;
    let _lock = credentials_lock(dir)?;
    let index = TokenIndex::load(dir)?;
    ensure!(
        index.is_admin(running_admin_digest) && index.is_admin(&load_admin(dir)?.digest()),
        "网关运行期间不支持更换 Admin Control Token"
    );
    Ok(index)
}

/// 仅供可信本机控制面读取稳定的 Admin 密钥；不得放入 PTY 或外部 Agent 配置。
pub fn read_admin_token(home: &Path) -> Result<SecretToken> {
    let dir = home.join("gateway");
    check_dir(&dir, true)?;
    load_admin(&dir)
}

/// 本机控制面持 Admin 密钥为可信主体签发令牌，只持久化摘要。服务运行期间签发后
/// 需调用 Admin reload 发布新索引；此函数不是 HTTP 入口。
pub fn issue_scoped_token(
    home: &Path,
    admin: &SecretToken,
    principal: TokenPrincipal,
) -> Result<SecretToken> {
    ensure!(
        !principal.principal_id.trim().is_empty() && !principal.scopes.is_empty(),
        "作用域令牌须绑定主体和权限"
    );
    let dir = home.join("gateway");
    check_dir(&dir, true)?;
    let _lock = credentials_lock(&dir)?;
    let mut index = TokenIndex::load(&dir)?;
    ensure!(
        index.is_admin(&admin.digest()),
        "签发作用域令牌需要 Admin Control Token"
    );
    let token = SecretToken::generate()?;
    let digest = token.digest();
    if index.is_admin(&digest) || index.principal(&digest).is_some() {
        bail!("生成的令牌与现有令牌冲突");
    }
    index.scoped_tokens.insert(digest, principal);
    index.save(&dir)?;
    Ok(token)
}

pub(crate) fn cached_scoped_token(
    home: &Path,
    admin: &SecretToken,
    principal: TokenPrincipal,
) -> Result<(SecretToken, bool)> {
    ensure!(
        !principal.principal_id.trim().is_empty() && !principal.scopes.is_empty(),
        "作用域令牌须绑定主体和权限"
    );
    let dir = home.join("gateway");
    check_dir(&dir, true)?;
    let _lock = credentials_lock(&dir)?;
    let mut index = TokenIndex::load(&dir)?;
    ensure!(
        index.is_admin(&admin.digest()),
        "签发作用域令牌需要 Admin Control Token"
    );
    let mut cached = read_scoped_cache(&dir)?;
    for (digest, token) in &cached {
        if index.principal(digest) == Some(&principal)
            && bearer_digest(token).as_deref() == Some(digest)
        {
            return Ok((SecretToken(token.clone()), false));
        }
    }
    cached.retain(|digest, _| index.principal(digest).is_some());
    let token = SecretToken::generate()?;
    let digest = token.digest();
    ensure!(
        !index.is_admin(&digest) && index.principal(&digest).is_none(),
        "生成的令牌与现有令牌冲突"
    );
    cached.insert(digest.clone(), token.expose_secret().to_owned());
    // 缓存先发布，索引发布前缓存中的令牌不会被接受。
    save_scoped_cache(&dir, &cached)?;
    index.scoped_tokens.insert(digest, principal);
    index.save(&dir)?;
    Ok((token, true))
}

pub fn revoke_scoped_token(home: &Path, admin: &SecretToken, token: &SecretToken) -> Result<()> {
    let dir = home.join("gateway");
    check_dir(&dir, true)?;
    let _lock = credentials_lock(&dir)?;
    let mut index = TokenIndex::load(&dir)?;
    ensure!(
        index.is_admin(&admin.digest()),
        "撤销作用域令牌需要 Admin Control Token"
    );
    if index.scoped_tokens.remove(&token.digest()).is_some() {
        index.save(&dir)?;
    }
    Ok(())
}
