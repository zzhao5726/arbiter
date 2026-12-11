use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::time::Duration;

use chrono::Utc;
use hmac::{Hmac, Mac};
use reqwest::blocking::{Client, Response};
use reqwest::header::{self, HeaderMap, HeaderValue};
use reqwest::{Method, StatusCode, Url};
use sha2::Sha256;
use zeroize::Zeroizing;

use super::{
    BlobWrites, MANIFEST, RemoteManifest, Result, Revision, SyncBackend, SyncError, blob_path,
    shard_path,
};
use crate::manifest::{DeviceId, Sha256Hex};

const MAX_OBJECT: u64 = 128 * 1024 * 1024;
const DAV: &str = "DAV:";
const LIST_MISSING: StatusCode = StatusCode::NOT_FOUND;

pub enum WebDavAuth {
    Anonymous,
    Basic {
        username: String,
        password: Zeroizing<String>,
    },
    Bearer(Zeroizing<String>),
}

pub struct S3Credentials {
    pub access_key_id: String,
    pub secret_access_key: Zeroizing<String>,
    pub session_token: Option<Zeroizing<String>>,
}

pub struct WebDavBackend(HttpStore);
pub struct S3Backend(HttpStore);

impl WebDavBackend {
    /// `collection` 必须是已存在的同步目录；其下的 `blobs/` 和 `manifests/` 按需创建。
    pub fn new(collection: &str, auth: WebDavAuth) -> Result<Self> {
        Ok(Self(HttpStore::new(collection, Auth::Dav(auth))?))
    }
}

impl S3Backend {
    /// 使用 path-style S3 API（`endpoint/bucket/prefix/`）：兼容 AWS S3 与自建兼容服务。
    pub fn new(
        endpoint: &str,
        bucket: &str,
        prefix: &str,
        region: &str,
        credentials: S3Credentials,
    ) -> Result<Self> {
        let mut endpoint = base_url(endpoint)?;
        let valid_atom =
            |s: &str| !s.is_empty() && !matches!(s, "." | "..") && s.bytes().all(is_unreserved);
        if !valid_atom(bucket)
            || !valid_atom(region)
            || credentials.access_key_id.is_empty()
            || !credentials
                .access_key_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric())
            || credentials.secret_access_key.is_empty()
        {
            return Err(SyncError::Invalid("非法 S3 bucket、region 或凭据"));
        }
        let prefix = prefix.trim_matches('/');
        if !prefix.is_empty() && prefix.split('/').any(|part| !valid_atom(part)) {
            return Err(SyncError::Invalid(
                "S3 prefix 必须由非空 URL 安全路径段组成",
            ));
        }
        if endpoint
            .path()
            .split('/')
            .any(|part| !part.is_empty() && !valid_atom(part))
        {
            return Err(SyncError::Invalid("S3 endpoint 路径包含非 URL 安全字符"));
        }
        endpoint
            .path_segments_mut()
            .expect("HTTP URL")
            .pop_if_empty()
            .push(bucket)
            .push("");
        Ok(Self(HttpStore::new(
            endpoint.as_str(),
            Auth::S3 {
                prefix: if prefix.is_empty() {
                    String::new()
                } else {
                    format!("{prefix}/")
                },
                region: region.to_owned(),
                credentials,
            },
        )?))
    }
}

enum Auth {
    Dav(WebDavAuth),
    S3 {
        prefix: String,
        region: String,
        credentials: S3Credentials,
    },
}

struct HttpStore {
    client: Client,
    base: Url,
    auth: Auth,
    strong_cas_proven: bool,
}

fn base_url(value: &str) -> Result<Url> {
    let mut url = Url::parse(value).map_err(|_| SyncError::Invalid("无效同步 URL"))?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(SyncError::Invalid(
            "同步 URL 不允许内嵌凭据、查询参数或片段",
        ));
    }
    if !url.path().ends_with('/') {
        url.path_segments_mut().expect("HTTP URL").push("");
    }
    Ok(url)
}

impl HttpStore {
    fn new(endpoint: &str, auth: Auth) -> Result<Self> {
        let base = base_url(endpoint)?;
        if base.scheme() != "https"
            && !matches!(auth, Auth::Dav(WebDavAuth::Anonymous))
            && !matches!(base.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
        {
            return Err(SyncError::Invalid("带凭据的同步连接必须使用 HTTPS"));
        }
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(60))
            .build()?;
        Ok(Self {
            client,
            base,
            auth,
            strong_cas_proven: false,
        })
    }

    fn url(&self, path: &str) -> Url {
        let mut url = self.base.clone();
        let mut segments = url.path_segments_mut().expect("HTTP URL");
        segments.pop_if_empty();
        if let Auth::S3 { prefix, .. } = &self.auth {
            segments.extend(prefix.split_terminator('/'));
        }
        segments.extend(path.split('/'));
        drop(segments);
        url
    }

    fn send(
        &self,
        method: Method,
        url: Url,
        mut headers: HeaderMap,
        body: Option<&[u8]>,
    ) -> Result<Response> {
        if let Auth::S3 {
            region,
            credentials,
            ..
        } = &self.auth
        {
            sign_s3(
                &method,
                &url,
                &mut headers,
                body.unwrap_or_default(),
                region,
                credentials,
            )?;
        }
        let mut req = self.client.request(method, url).headers(headers);
        req = match &self.auth {
            Auth::Dav(WebDavAuth::Basic { username, password }) => {
                req.basic_auth(username, Some(password.as_str()))
            }
            Auth::Dav(WebDavAuth::Bearer(token)) => req.bearer_auth(token.as_str()),
            _ => req,
        };
        if let Some(body) = body {
            req = req.body(body.to_vec());
        }
        Ok(req.send()?)
    }

    fn get(&self, path: &str) -> Result<Option<Response>> {
        let response = self.send(Method::GET, self.url(path), revalidate(), None)?;
        match response.status() {
            StatusCode::OK => Ok(Some(response)),
            StatusCode::NOT_FOUND => Ok(None),
            status => Err(status_error("GET", status)),
        }
    }

    fn put(
        &self,
        path: &str,
        bytes: &[u8],
        condition: Option<Option<&Revision>>,
    ) -> Result<StatusCode> {
        if bytes.len() as u64 > MAX_OBJECT {
            return Err(SyncError::Invalid("同步对象超出大小限制"));
        }
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        );
        match condition {
            Some(Some(revision)) => {
                // 用 Latin-1 在可序列化的 Revision 中无损保存 RFC 允许的 obs-text。
                let bytes = revision
                    .0
                    .chars()
                    .map(u8::try_from)
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(|_| SyncError::WeakPreconditionUnsupported)?;
                let value = HeaderValue::from_bytes(&bytes)
                    .map_err(|_| SyncError::WeakPreconditionUnsupported)?;
                if !is_strong_etag(&value) {
                    return Err(SyncError::WeakPreconditionUnsupported);
                }
                headers.insert(header::IF_MATCH, value);
            }
            Some(None) => {
                headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
            }
            None => {}
        }
        let response = self.send(Method::PUT, self.url(path), headers, Some(bytes))?;
        Ok(response.status())
    }

    fn ensure_collection(&self, path: &str) -> Result<()> {
        if matches!(self.auth, Auth::Dav(_)) {
            let response = self.send(
                Method::from_bytes(b"MKCOL").expect("MKCOL"),
                self.url(path),
                HeaderMap::new(),
                None,
            )?;
            if !matches!(
                response.status(),
                StatusCode::CREATED | StatusCode::METHOD_NOT_ALLOWED
            ) {
                return Err(status_error("MKCOL", response.status()));
            }
        }
        Ok(())
    }

    fn read_manifest(&self) -> Result<Option<RemoteManifest>> {
        self.get(MANIFEST)?
            .map(|response| {
                let revision = etag(&response)?;
                Ok(RemoteManifest {
                    revision,
                    encrypted: read_response(response)?,
                })
            })
            .transpose()
    }

    fn probe_strong_cas(&mut self) -> Result<()> {
        if self.strong_cas_proven {
            return Ok(());
        }
        // 使用同目录的私有随机对象；任何不支持条件写的服务端都不会触碰真实清单。
        let path = format!("arbiter-cas-probe-{}.json", uuid::Uuid::new_v4());
        let initial = self.put(&path, b"0", Some(None))?;
        if !put_confirmed(initial) {
            return Err(probe_status(initial));
        }
        let result = (|| {
            let fetch = |expected: &[u8]| -> Result<Revision> {
                let response = self
                    .get(&path)?
                    .ok_or(SyncError::WeakPreconditionUnsupported)?;
                let tag = etag(&response)?;
                if read_response(response)? != expected {
                    return Err(SyncError::WeakPreconditionUnsupported);
                }
                Ok(tag)
            };
            let old = fetch(b"0")?;
            let create = self.put(&path, b"not-created", Some(None))?;
            if create != StatusCode::PRECONDITION_FAILED {
                return Err(probe_status(create));
            }
            if fetch(b"0")? != old {
                return Err(SyncError::WeakPreconditionUnsupported);
            }
            let replace = self.put(&path, b"1", Some(Some(&old)))?;
            if !put_confirmed(replace) {
                return Err(probe_status(replace));
            }
            let current = fetch(b"1")?;
            if old == current {
                return Err(SyncError::WeakPreconditionUnsupported);
            }
            let stale = self.put(&path, b"not-replaced", Some(Some(&old)))?;
            if stale != StatusCode::PRECONDITION_FAILED {
                return Err(probe_status(stale));
            }
            if fetch(b"1")? != current {
                return Err(SyncError::WeakPreconditionUnsupported);
            }
            Ok(())
        })();
        // PUT 权限与 DELETE 权限可以分开配置；探针清理失败不改变能力判定。
        let _ = self.send(Method::DELETE, self.url(&path), HeaderMap::new(), None);
        result?;
        self.strong_cas_proven = true;
        Ok(())
    }

    fn upload_blobs(&self, blobs: BlobWrites<'_>) -> Result<()> {
        let mut collection_ready = false;
        for id in blobs.referenced {
            let path = blob_path(id);
            if let Some(response) = self.get(&path)? {
                id.verify(&read_response(response)?)?;
                continue;
            }
            let bytes = blobs
                .staged
                .get(id)
                .ok_or_else(|| SyncError::MissingBlob(id.clone()))?;
            id.verify(bytes)?;
            if !collection_ready {
                self.ensure_collection("blobs/")?;
                collection_ready = true;
            }
            // 地址是随机 nonce 信封的密文摘要；同地址并发 PUT 只能写入相同字节。
            let status = self.put(&path, bytes, None)?;
            if !put_confirmed(status) {
                return Err(status_error("PUT", status));
            }
        }
        Ok(())
    }

    fn commit(
        &mut self,
        expected: Option<&Revision>,
        encrypted: &[u8],
        blobs: BlobWrites<'_>,
    ) -> Result<Revision> {
        self.probe_strong_cas()?;
        self.upload_blobs(blobs)?;
        let status = self.put(MANIFEST, encrypted, Some(expected))?;
        if status == StatusCode::PRECONDITION_FAILED
            || (status == StatusCode::CONFLICT && matches!(self.auth, Auth::S3 { .. }))
        {
            return Err(SyncError::PreconditionFailed);
        }
        if !put_confirmed(status) {
            return Err(status_error("PUT", status));
        }
        // WebDAV 可以不在 PUT 回包发 ETag。重新读取强 ETag，且只认可本次提交的内容。
        match self.read_manifest()? {
            Some(remote) if remote.encrypted == encrypted => Ok(remote.revision),
            _ => Err(SyncError::PreconditionFailed),
        }
    }

    fn list_dav(&self) -> Result<Vec<DeviceId>> {
        let directory = self.url("manifests/");
        let mut headers = revalidate();
        headers.insert("depth", HeaderValue::from_static("1"));
        let response = self.send(
            Method::from_bytes(b"PROPFIND").expect("PROPFIND"),
            directory.clone(),
            headers,
            None,
        )?;
        match response.status() {
            LIST_MISSING => return Ok(Vec::new()),
            StatusCode::MULTI_STATUS => {}
            status => return Err(status_error("PROPFIND", status)),
        }
        let bytes = read_response(response)?;
        let xml = parse_xml(&bytes)?;
        let root = xml.root_element();
        if !root.has_tag_name((DAV, "multistatus")) {
            return Err(SyncError::Invalid("WebDAV 清单列举缺少 multistatus"));
        }
        let mut ids = BTreeSet::new();
        for node in root
            .children()
            .filter(|n| n.has_tag_name((DAV, "response")))
        {
            let href = node
                .children()
                .find(|n| n.has_tag_name((DAV, "href")))
                .and_then(|n| n.text())
                .ok_or(SyncError::Invalid("WebDAV 清单列举缺少 href"))?;
            let url = directory
                .join(href.trim())
                .map_err(|_| SyncError::Invalid("WebDAV href 无效"))?;
            if url.origin() == directory.origin()
                && let Some(device) = url.path().strip_prefix(directory.path()).and_then(shard_id)
            {
                ids.insert(device);
            }
        }
        Ok(ids.into_iter().collect())
    }

    fn list_s3(&self, prefix: &str) -> Result<Vec<DeviceId>> {
        let key_prefix = format!("{prefix}manifests/");
        let mut ids = BTreeSet::new();
        let mut tokens = BTreeSet::new();
        let mut token = None::<String>;
        loop {
            let mut query = BTreeMap::from([("list-type", "2"), ("prefix", key_prefix.as_str())]);
            if let Some(token) = &token {
                query.insert("continuation-token", token);
            }
            let mut url = self.base.clone();
            // ListObjectsV2 访问 bucket 根，而不是对象 prefix。
            url.set_path(self.base.path().trim_end_matches('/'));
            url.set_query(Some(
                &query
                    .into_iter()
                    .map(|(k, v)| format!("{k}={}", aws_encode(v)))
                    .collect::<Vec<_>>()
                    .join("&"),
            ));
            let response = self.send(Method::GET, url, revalidate(), None)?;
            if response.status() != StatusCode::OK {
                return Err(status_error("ListObjectsV2", response.status()));
            }
            let bytes = read_response(response)?;
            let xml = parse_xml(&bytes)?;
            let root = xml.root_element();
            let child = |name: &str| {
                root.children()
                    .find(|n| n.has_tag_name(name))
                    .and_then(|n| n.text())
            };
            if !root.has_tag_name("ListBucketResult") {
                return Err(SyncError::Invalid("S3 ListObjectsV2 响应无效"));
            }
            for key in root
                .children()
                .filter(|n| n.has_tag_name("Contents"))
                .flat_map(|n| n.children())
                .filter(|n| n.has_tag_name("Key"))
                .filter_map(|n| n.text())
            {
                if let Some(device) = key.strip_prefix(&key_prefix).and_then(shard_id) {
                    ids.insert(device);
                }
            }
            match child("IsTruncated") {
                Some("false") => return Ok(ids.into_iter().collect()),
                Some("true") => {
                    let next = child("NextContinuationToken")
                        .filter(|s| !s.is_empty())
                        .ok_or(SyncError::Invalid("S3 缺少续页令牌"))?
                        .to_owned();
                    if !tokens.insert(next.clone()) {
                        return Err(SyncError::Invalid("S3 续页令牌重复"));
                    }
                    token = Some(next);
                }
                _ => return Err(SyncError::Invalid("S3 缺少有效的 IsTruncated")),
            }
        }
    }
}

macro_rules! impl_backend {
    ($backend:ty) => {
        impl SyncBackend for $backend {
            fn read_blob(&mut self, id: &Sha256Hex) -> Result<Option<Vec<u8>>> {
                self.0.get(&blob_path(id))?.map(read_response).transpose()
            }

            fn read_manifest(&mut self) -> Result<Option<RemoteManifest>> {
                self.0.read_manifest()
            }

            fn commit_manifest(
                &mut self,
                expected: Option<&Revision>,
                encrypted: &[u8],
                blobs: BlobWrites<'_>,
            ) -> Result<Revision> {
                self.0.commit(expected, encrypted, blobs)
            }

            fn list_shards(&mut self) -> Result<Vec<DeviceId>> {
                match &self.0.auth {
                    Auth::Dav(_) => self.0.list_dav(),
                    Auth::S3 { prefix, .. } => self.0.list_s3(prefix),
                }
            }

            fn read_shard(&mut self, device: &DeviceId) -> Result<Option<Vec<u8>>> {
                self.0
                    .get(&shard_path(device))?
                    .map(read_response)
                    .transpose()
            }

            fn write_shard(
                &mut self,
                device: &DeviceId,
                encrypted: &[u8],
                blobs: BlobWrites<'_>,
            ) -> Result<()> {
                self.0.upload_blobs(blobs)?;
                self.0.ensure_collection("manifests/")?;
                let status = self.0.put(&shard_path(device), encrypted, None)?;
                if put_confirmed(status) {
                    Ok(())
                } else {
                    Err(status_error("PUT", status))
                }
            }
        }
    };
}
impl_backend!(WebDavBackend);
impl_backend!(S3Backend);

fn shard_id(name: &str) -> Option<DeviceId> {
    DeviceId::new(name.strip_suffix(".json")?).ok()
}

fn parse_xml(bytes: &[u8]) -> Result<roxmltree::Document<'_>> {
    let text = std::str::from_utf8(bytes).map_err(|_| SyncError::Invalid("远端 XML 不是 UTF-8"))?;
    roxmltree::Document::parse(text).map_err(|_| SyncError::Invalid("远端 XML 无法解析"))
}

fn read_response(response: Response) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    response.take(MAX_OBJECT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_OBJECT {
        return Err(SyncError::Invalid("同步对象超出大小限制"));
    }
    Ok(bytes)
}

fn is_strong_etag(value: &HeaderValue) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 2
        && bytes[0] == b'"'
        && bytes[bytes.len() - 1] == b'"'
        && bytes[1..bytes.len() - 1]
            .iter()
            .all(|&b| matches!(b, 0x21 | 0x23..=0x7e | 0x80..=0xff))
}

fn etag(response: &Response) -> Result<Revision> {
    let mut tags = response.headers().get_all(header::ETAG).iter();
    let tag = tags
        .next()
        .filter(|tag| is_strong_etag(tag) && tags.next().is_none())
        .ok_or(SyncError::WeakPreconditionUnsupported)?;
    Ok(Revision(
        tag.as_bytes().iter().copied().map(char::from).collect(),
    ))
}

fn revalidate() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers
}

fn put_confirmed(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::OK | StatusCode::CREATED | StatusCode::NO_CONTENT
    )
}

fn status_error(method: &'static str, status: StatusCode) -> SyncError {
    SyncError::HttpStatus {
        method,
        status: status.as_u16(),
    }
}

fn probe_status(status: StatusCode) -> SyncError {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => {
            status_error("CAS probe PUT", status)
        }
        _ if status.is_server_error() && status != StatusCode::NOT_IMPLEMENTED => {
            status_error("CAS probe PUT", status)
        }
        _ => SyncError::WeakPreconditionUnsupported,
    }
}

fn is_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~')
}

fn aws_encode(value: &str) -> String {
    use std::fmt::Write as _;
    let mut output = String::new();
    for b in value.bytes() {
        if is_unreserved(b) {
            output.push(b as char);
        } else {
            let _ = write!(output, "%{b:02X}");
        }
    }
    output
}

fn sign_s3(
    method: &Method,
    url: &Url,
    headers: &mut HeaderMap,
    body: &[u8],
    region: &str,
    credentials: &S3Credentials,
) -> Result<()> {
    let now = Utc::now();
    let day = now.format("%Y%m%d").to_string();
    let time = now.format("%Y%m%dT%H%M%SZ").to_string();
    let hash = Sha256Hex::of(body).to_string();
    let mut host = url.host_str().expect("验证过的 URL").to_owned();
    if let Some(port) = url.port() {
        host.push_str(&format!(":{port}"));
    }
    let mut signed = BTreeMap::from([
        ("host", host.as_str()),
        ("x-amz-content-sha256", hash.as_str()),
        ("x-amz-date", time.as_str()),
    ]);
    if let Some(token) = &credentials.session_token {
        signed.insert("x-amz-security-token", token.as_str());
    }
    let mut canonical_headers = Zeroizing::new(String::new());
    for (name, value) in &signed {
        let mut header_value =
            HeaderValue::from_str(value).map_err(|_| SyncError::Invalid("无效 S3 签名头"))?;
        header_value.set_sensitive(*name == "x-amz-security-token");
        headers.insert(*name, header_value);
        canonical_headers.push_str(&format!("{name}:{}\n", value.trim()));
    }
    let names = signed.keys().copied().collect::<Vec<_>>().join(";");
    let canonical = Zeroizing::new(format!(
        "{method}\n{}\n{}\n{}\n{names}\n{hash}",
        url.path(),
        url.query().unwrap_or_default(),
        *canonical_headers
    ));
    let scope = format!("{day}/{region}/s3/aws4_request");
    let message = format!(
        "AWS4-HMAC-SHA256\n{time}\n{scope}\n{}",
        Sha256Hex::of(canonical.as_bytes())
    );
    fn hmac(key: &[u8], data: &[u8]) -> Zeroizing<[u8; 32]> {
        let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC 支持任意长度密钥");
        mac.update(data);
        Zeroizing::new(mac.finalize().into_bytes().into())
    }
    let secret = Zeroizing::new(format!("AWS4{}", credentials.secret_access_key.as_str()));
    let mut key = hmac(secret.as_bytes(), day.as_bytes());
    for part in [region, "s3", "aws4_request"] {
        key = hmac(&*key, part.as_bytes());
    }
    let signature: String = hmac(&*key, message.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let mut authorization = HeaderValue::from_str(&format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={signature}",
        credentials.access_key_id
    ))
    .map_err(|_| SyncError::Invalid("无效 S3 Authorization"))?;
    authorization.set_sensitive(true);
    headers.insert(header::AUTHORIZATION, authorization);
    Ok(())
}
