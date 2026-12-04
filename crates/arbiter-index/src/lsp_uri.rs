use anyhow::{Context, Result, anyhow, bail};
use flate2::read::DeflateDecoder;
use lsp_types::{LocationLink, Position, Range};
use serde_json::Value;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub const MAX_JAR_ENTRY_BYTES: usize = 4 * 1024 * 1024;

const ZIP_LOCAL_FILE_HEADER_SIG: u32 = 0x0403_4b50;
const ZIP_CENTRAL_DIR_HEADER_SIG: u32 = 0x0201_4b50;
const ZIP_EOCD_SIG: u32 = 0x0605_4b50;
const ZIP_EOCD_MIN_LEN: usize = 22;
const ZIP_MAX_COMMENT_LEN: usize = 65_535;
const ZIP_MAX_CD_BYTES: usize = 64 * 1024 * 1024;
const CLASSFILE_MAGIC: [u8; 4] = [0xCA, 0xFE, 0xBA, 0xBE];
const CLASSFILE_FALLBACK_TEXT: &str = "// 该条目为编译后字节码，未关联 sources.jar\n";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LspTargetUri {
    File(PathBuf),
    Jdt {
        uri: String,
        display_name: String,
    },
    Jar {
        uri: String,
        jar_path: PathBuf,
        inner_path: String,
        display_name: String,
    },
}

impl LspTargetUri {
    pub fn raw_uri(&self) -> String {
        match self {
            Self::File(path) => path_to_uri_string(path),
            Self::Jdt { uri, .. } | Self::Jar { uri, .. } => uri.clone(),
        }
    }

    pub fn display_name(&self) -> String {
        match self {
            Self::File(path) => path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| path.to_string_lossy().into_owned()),
            Self::Jdt { display_name, .. } | Self::Jar { display_name, .. } => {
                display_name.clone()
            }
        }
    }

    pub fn is_virtual(&self) -> bool {
        matches!(self, Self::Jdt { .. } | Self::Jar { .. })
    }

    pub fn file_path(&self) -> Option<&Path> {
        match self {
            Self::File(path) => Some(path.as_path()),
            Self::Jdt { .. } | Self::Jar { .. } => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LspLocationHit {
    pub path: PathBuf,
    pub target: LspTargetUri,
    pub raw_uri: String,
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub end_col: u32,
}

fn percent_decode(raw: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(raw.len());
    let src = raw.as_bytes();
    let mut i = 0usize;
    while i < src.len() {
        if src[i] == b'%' && i + 2 < src.len() {
            if let Ok(hex) = std::str::from_utf8(&src[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    bytes.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        bytes.push(src[i]);
        i += 1;
    }
    String::from_utf8(bytes).ok()
}

pub fn path_to_uri_string(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let normalized = if raw.starts_with('/') {
        raw
    } else {
        format!("/{raw}")
    };
    let mut encoded = String::from("file://");
    for &b in normalized.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~' | b':') {
            encoded.push(b as char);
        } else {
            encoded.push_str(&format!("%{:02X}", b));
        }
    }
    encoded
}

pub fn uri_string_to_path(uri: &str) -> Option<PathBuf> {
    let raw = uri.strip_prefix("file://")?;
    let raw = if raw.starts_with("localhost/") {
        &raw["localhost".len()..]
    } else {
        raw
    };
    let decoded = percent_decode(raw)?;
    if decoded.is_empty() {
        return None;
    }
    #[cfg(target_os = "windows")]
    let decoded = decoded.strip_prefix('/').unwrap_or(&decoded).to_string();
    Some(PathBuf::from(decoded))
}

pub fn parse_lsp_uri(uri: &str) -> Option<LspTargetUri> {
    if uri.starts_with("file://") {
        let path = uri_string_to_path(uri)?;
        return Some(LspTargetUri::File(path));
    }

    if let Some(rest) = uri.strip_prefix("jdt://") {
        let path_part = rest
            .split(['?', '#'])
            .next()
            .unwrap_or(rest)
            .trim_end_matches('/');
        let last_seg = path_part
            .rsplit('/')
            .find(|s| !s.is_empty())
            .and_then(percent_decode)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| uri.to_string());
        return Some(LspTargetUri::Jdt {
            uri: uri.to_string(),
            display_name: last_seg,
        });
    }

    if let Some(rest) = uri.strip_prefix("jar:") {
        let (jar_part, inner_raw) = rest
            .split_once("!/")
            .or_else(|| rest.split_once('!'))?;
        let jar_path = if jar_part.starts_with("file://") {
            uri_string_to_path(jar_part)?
        } else if jar_part.starts_with("//") {
            uri_string_to_path(&format!("file:{jar_part}"))?
        } else {
            let decoded = percent_decode(jar_part)?;
            if decoded.is_empty() {
                return None;
            }
            PathBuf::from(decoded)
        };
        let inner_decoded = percent_decode(inner_raw)?;
        let inner_path = inner_decoded.trim_start_matches('/').to_string();
        if inner_path.is_empty() {
            return None;
        }
        let display_name = inner_path
            .rsplit('/')
            .find(|s| !s.is_empty())
            .unwrap_or(&inner_path)
            .to_string();
        return Some(LspTargetUri::Jar {
            uri: uri.to_string(),
            jar_path,
            inner_path,
            display_name,
        });
    }

    None
}

fn read_u16_le(buf: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([buf[offset], buf[offset + 1]])
}

fn read_u32_le(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

fn normalize_and_validate_jar_inner_path(inner_path: &str) -> Result<String> {
    if inner_path.contains('\0') || inner_path.contains('\\') {
        bail!("invalid jar entry path: contains forbidden characters");
    }
    let trimmed = inner_path.trim_start_matches('/');
    if trimmed.is_empty() {
        bail!("empty jar entry path");
    }
    let mut parts = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            bail!("path traversal '..' is not allowed in jar entry path: {inner_path}");
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        bail!("empty jar entry path");
    }
    Ok(parts.join("/"))
}

struct ZipEntryMeta {
    compression_method: u16,
    compressed_size: u32,
    uncompressed_size: u32,
    local_header_offset: u32,
}

fn find_eocd_offset(tail: &[u8]) -> Option<usize> {
    if tail.len() < ZIP_EOCD_MIN_LEN {
        return None;
    }
    let sig_bytes = ZIP_EOCD_SIG.to_le_bytes();
    let max_pos = tail.len() - ZIP_EOCD_MIN_LEN;
    for pos in (0..=max_pos).rev() {
        if tail[pos..pos + 4] == sig_bytes {
            let comment_len = read_u16_le(tail, pos + 20) as usize;
            if pos + ZIP_EOCD_MIN_LEN + comment_len == tail.len() {
                return Some(pos);
            }
        }
    }
    None
}

fn locate_jar_entry(file: &mut File, file_len: u64, target_path: &str) -> Result<ZipEntryMeta> {
    if file_len < ZIP_EOCD_MIN_LEN as u64 {
        bail!("invalid zip/jar archive: file too small ({file_len} bytes)");
    }
    let tail_len = file_len.min((ZIP_EOCD_MIN_LEN + ZIP_MAX_COMMENT_LEN) as u64) as usize;
    file.seek(SeekFrom::Start(file_len - tail_len as u64))?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail)?;

    let eocd_pos = find_eocd_offset(&tail)
        .ok_or_else(|| anyhow!("ZIP End-of-Central-Directory record not found"))?;
    let eocd = &tail[eocd_pos..];
    let cd_size = read_u32_le(eocd, 12) as u64;
    let cd_offset = read_u32_le(eocd, 16) as u64;

    if cd_size > ZIP_MAX_CD_BYTES as u64 {
        bail!("ZIP central directory too large: {cd_size} bytes");
    }
    if cd_offset.saturating_add(cd_size) > file_len {
        bail!("ZIP central directory out of bounds");
    }

    file.seek(SeekFrom::Start(cd_offset))?;
    let mut cd_buf = vec![0u8; cd_size as usize];
    file.read_exact(&mut cd_buf)?;

    let mut cursor = 0usize;
    while cursor + 46 <= cd_buf.len() {
        let sig = read_u32_le(&cd_buf, cursor);
        if sig != ZIP_CENTRAL_DIR_HEADER_SIG {
            bail!("invalid ZIP central directory entry signature: 0x{sig:08x}");
        }
        let compression_method = read_u16_le(&cd_buf, cursor + 10);
        let compressed_size = read_u32_le(&cd_buf, cursor + 20);
        let uncompressed_size = read_u32_le(&cd_buf, cursor + 24);
        let name_len = read_u16_le(&cd_buf, cursor + 28) as usize;
        let extra_len = read_u16_le(&cd_buf, cursor + 30) as usize;
        let comment_len = read_u16_le(&cd_buf, cursor + 32) as usize;
        let local_header_offset = read_u32_le(&cd_buf, cursor + 42);

        let next_cursor = cursor
            .checked_add(46)
            .and_then(|v| v.checked_add(name_len))
            .and_then(|v| v.checked_add(extra_len))
            .and_then(|v| v.checked_add(comment_len))
            .ok_or_else(|| anyhow!("ZIP central directory entry length overflow"))?;
        if next_cursor > cd_buf.len() {
            bail!("truncated ZIP central directory entry");
        }

        let name_bytes = &cd_buf[cursor + 46..cursor + 46 + name_len];
        let entry_name = String::from_utf8_lossy(name_bytes);
        if entry_name.trim_start_matches('/') == target_path {
            return Ok(ZipEntryMeta {
                compression_method,
                compressed_size,
                uncompressed_size,
                local_header_offset,
            });
        }
        cursor = next_cursor;
    }

    bail!("entry '{target_path}' not found in jar archive")
}

pub fn read_jar_entry(jar_path: &Path, inner_path: &str) -> Result<String> {
    let normalized = normalize_and_validate_jar_inner_path(inner_path)?;
    let mut file = File::open(jar_path)
        .with_context(|| format!("failed to open jar archive: {}", jar_path.display()))?;
    let file_len = file.metadata()?.len();
    let meta = locate_jar_entry(&mut file, file_len, &normalized)
        .with_context(|| format!("in jar {}", jar_path.display()))?;

    if meta.uncompressed_size as usize > MAX_JAR_ENTRY_BYTES {
        bail!(
            "jar entry '{}' exceeds maximum allowed size ({} > {} bytes)",
            normalized,
            meta.uncompressed_size,
            MAX_JAR_ENTRY_BYTES
        );
    }

    let lh_offset = meta.local_header_offset as u64;
    if lh_offset.saturating_add(30) > file_len {
        bail!("ZIP local file header out of bounds");
    }
    file.seek(SeekFrom::Start(lh_offset))?;
    let mut lh = [0u8; 30];
    file.read_exact(&mut lh)?;
    let lh_sig = read_u32_le(&lh, 0);
    if lh_sig != ZIP_LOCAL_FILE_HEADER_SIG {
        bail!("invalid ZIP local file header signature: 0x{lh_sig:08x}");
    }
    let lh_name_len = read_u16_le(&lh, 26) as u64;
    let lh_extra_len = read_u16_le(&lh, 28) as u64;
    let data_offset = lh_offset
        .checked_add(30)
        .and_then(|v| v.checked_add(lh_name_len))
        .and_then(|v| v.checked_add(lh_extra_len))
        .ok_or_else(|| anyhow!("ZIP data offset overflow"))?;
    if data_offset.saturating_add(meta.compressed_size as u64) > file_len {
        bail!("ZIP entry compressed payload out of bounds");
    }
    file.seek(SeekFrom::Start(data_offset))?;

    let mut raw_bytes = Vec::with_capacity(
        (meta.uncompressed_size as usize).min(MAX_JAR_ENTRY_BYTES),
    );
    match meta.compression_method {
        0 => {
            if meta.compressed_size as usize > MAX_JAR_ENTRY_BYTES {
                bail!(
                    "stored jar entry '{}' exceeds maximum allowed size ({MAX_JAR_ENTRY_BYTES} bytes)",
                    normalized
                );
            }
            file.take((meta.compressed_size as u64).min((MAX_JAR_ENTRY_BYTES + 1) as u64))
                .read_to_end(&mut raw_bytes)?;
        }
        8 => {
            let compressed_reader = file.take(meta.compressed_size as u64);
            let decoder = DeflateDecoder::new(compressed_reader);
            decoder
                .take((MAX_JAR_ENTRY_BYTES + 1) as u64)
                .read_to_end(&mut raw_bytes)?;
        }
        other => {
            bail!("unsupported ZIP compression method: {other}");
        }
    }

    if raw_bytes.len() > MAX_JAR_ENTRY_BYTES {
        bail!(
            "jar entry '{}' decompressed payload exceeds maximum allowed size ({MAX_JAR_ENTRY_BYTES} bytes)",
            normalized
        );
    }

    if raw_bytes.starts_with(&CLASSFILE_MAGIC) {
        return Ok(CLASSFILE_FALLBACK_TEXT.to_string());
    }

    match String::from_utf8(raw_bytes) {
        Ok(text) => Ok(text),
        Err(err) => {
            let is_class = Path::new(&normalized)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("class"));
            if is_class {
                Ok(CLASSFILE_FALLBACK_TEXT.to_string())
            } else {
                Err(anyhow!("jar entry '{}' is not valid UTF-8: {err}", normalized))
            }
        }
    }
}

pub fn char_col_1based_to_utf16_col(line: &str, char_col_1based: u32) -> u32 {
    let target_chars = char_col_1based.saturating_sub(1) as usize;
    let mut u16_count = 0u32;
    for (idx, ch) in line.chars().enumerate() {
        if idx >= target_chars {
            break;
        }
        u16_count += ch.len_utf16() as u32;
    }
    u16_count
}

pub fn utf16_col_0based_to_char_col_1based(line: &str, utf16_col: u32) -> u32 {
    let mut seen_u16 = 0u32;
    let mut chars = 0u32;
    for ch in line.chars() {
        if seen_u16 >= utf16_col {
            break;
        }
        seen_u16 += ch.len_utf16() as u32;
        chars += 1;
    }
    chars + 1
}

pub fn parse_location_hits(value: &Value) -> Vec<LspLocationHit> {
    let mut out = Vec::new();
    match value {
        Value::Null => {}
        Value::Array(items) => {
            for item in items {
                if let Some(hit) = parse_single_location_obj(item) {
                    out.push(hit);
                }
            }
        }
        Value::Object(_) => {
            if let Some(hit) = parse_single_location_obj(value) {
                out.push(hit);
            }
        }
        _ => {}
    }
    out
}

fn parse_single_location_obj(obj: &Value) -> Option<LspLocationHit> {
    let raw_uri = obj
        .get("targetUri")
        .or_else(|| obj.get("uri"))
        .and_then(|v| v.as_str())?;
    let target = parse_lsp_uri(raw_uri)?;
    let path = match &target {
        LspTargetUri::File(p) => p.clone(),
        LspTargetUri::Jdt { display_name, .. } | LspTargetUri::Jar { display_name, .. } => {
            PathBuf::from(display_name)
        }
    };
    let range = obj
        .get("targetSelectionRange")
        .or_else(|| obj.get("targetRange"))
        .or_else(|| obj.get("range"))?;
    let sl = range.get("start")?.get("line")?.as_u64()? as u32;
    let sc = range.get("start")?.get("character")?.as_u64()? as u32;
    let el = range
        .get("end")
        .and_then(|e| e.get("line"))
        .and_then(|v| v.as_u64())
        .map(|v| v as u32)
        .unwrap_or(sl);
    let ec = range
        .get("end")
        .and_then(|e| e.get("character"))
        .and_then(|v| v.as_u64())
        .map(|v| v as u32)
        .unwrap_or(sc);
    Some(LspLocationHit {
        path,
        target,
        raw_uri: raw_uri.to_string(),
        line: sl + 1,
        col: sc + 1,
        end_line: el + 1,
        end_col: ec + 1,
    })
}

fn apply_utf16_cols_with_line(hit: &mut LspLocationHit, line_text: &str) {
    let trimmed = line_text.trim_end_matches(['\r', '\n']);
    let start_utf16 = hit.col.saturating_sub(1);
    hit.col = utf16_col_0based_to_char_col_1based(trimmed, start_utf16);
    if hit.end_line == hit.line {
        let end_utf16 = hit.end_col.saturating_sub(1);
        hit.end_col = utf16_col_0based_to_char_col_1based(trimmed, end_utf16);
    }
}

pub fn resolve_hit_char_columns(hit: &mut LspLocationHit, line_text: Option<&str>) {
    if let Some(text) = line_text {
        apply_utf16_cols_with_line(hit, text);
        return;
    }

    let LspTargetUri::File(path) = &hit.target else {
        return;
    };
    let target_line = hit.line;
    if target_line == 0 {
        return;
    }
    let Ok(file) = File::open(path) else {
        return;
    };
    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    for idx in 1..=target_line {
        buf.clear();
        let Ok(n) = reader.read_until(b'\n', &mut buf) else {
            return;
        };
        if n == 0 {
            return;
        }
        if idx == target_line {
            if let Ok(line) = std::str::from_utf8(&buf) {
                apply_utf16_cols_with_line(hit, line);
            }
            return;
        }
    }
}

pub fn hits_to_location_links(hits: &[LspLocationHit]) -> Vec<LocationLink> {
    hits.iter()
        .filter_map(|hit| {
            let uri = hit
                .raw_uri
                .parse::<lsp_types::Uri>()
                .ok()
                .or_else(|| hit.target.raw_uri().parse::<lsp_types::Uri>().ok())?;
            let pos = Position::new(hit.line.saturating_sub(1), hit.col.saturating_sub(1));
            let end_pos = Position::new(
                hit.end_line.saturating_sub(1),
                hit.end_col.saturating_sub(1),
            );
            let range = Range::new(pos, end_pos);
            Some(LocationLink {
                origin_selection_range: None,
                target_uri: uri,
                target_range: range,
                target_selection_range: range,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use serde_json::json;
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "arbiter_lsp_uri_test_{}_{}_{}",
                prefix,
                std::process::id(),
                nanos
            ));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct ZipEntrySpec<'a> {
        name: &'a str,
        method: u16,
        compressed: Vec<u8>,
        declared_uncompressed_size: u32,
        crc32: u32,
    }

    fn build_zip_bytes(entries: &[ZipEntrySpec<'_>]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();

        for entry in entries {
            let local_offset = out.len() as u32;
            let name_bytes = entry.name.as_bytes();
            let comp_len = entry.compressed.len() as u32;

            // Local file header (30 bytes)
            out.extend_from_slice(&ZIP_LOCAL_FILE_HEADER_SIG.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&entry.method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&entry.crc32.to_le_bytes());
            out.extend_from_slice(&comp_len.to_le_bytes());
            out.extend_from_slice(&entry.declared_uncompressed_size.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(&entry.compressed);

            // Central directory header (46 bytes)
            cd.extend_from_slice(&ZIP_CENTRAL_DIR_HEADER_SIG.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&entry.method.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&entry.crc32.to_le_bytes());
            cd.extend_from_slice(&comp_len.to_le_bytes());
            cd.extend_from_slice(&entry.declared_uncompressed_size.to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_offset.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }

        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);

        // End of central directory (22 bytes)
        let total_entries = entries.len() as u16;
        out.extend_from_slice(&ZIP_EOCD_SIG.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&total_entries.to_le_bytes());
        out.extend_from_slice(&total_entries.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());

        out
    }

    fn deflate_compress(data: &[u8]) -> Vec<u8> {
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(data).expect("write deflate");
        encoder.finish().expect("finish deflate")
    }

    #[test]
    fn test_uri_roundtrip_and_virtual_schemes() {
        let path = Path::new("/Users/dev/项目 目录/Main.java");
        let uri = path_to_uri_string(path);
        assert_eq!(
            uri,
            "file:///Users/dev/%E9%A1%B9%E7%9B%AE%20%E7%9B%AE%E5%BD%95/Main.java"
        );
        assert_eq!(uri_string_to_path(&uri), Some(path.to_path_buf()));

        let file_target = parse_lsp_uri(&uri).expect("parse file uri");
        assert!(!file_target.is_virtual());
        assert_eq!(file_target.file_path(), Some(path));
        assert_eq!(file_target.display_name(), "Main.java");
        assert_eq!(file_target.raw_uri(), uri);

        let jdt_uri = "jdt://contents/rt.jar/java.lang/String.class?=demo/path";
        let jdt_target = parse_lsp_uri(jdt_uri).expect("parse jdt uri");
        assert!(jdt_target.is_virtual());
        assert_eq!(jdt_target.file_path(), None);
        assert_eq!(jdt_target.display_name(), "String.class");
        assert_eq!(jdt_target.raw_uri(), jdt_uri);

        let jar_file_uri =
            "jar:file:///Users/dev/%E4%BE%9D%E8%B5%96/lib.jar!/com/foo/%E6%B5%8B%E8%AF%95.java";
        let jar_target = parse_lsp_uri(jar_file_uri).expect("parse jar:file:// uri");
        assert!(jar_target.is_virtual());
        assert_eq!(jar_target.file_path(), None);
        assert_eq!(jar_target.display_name(), "测试.java");
        match &jar_target {
            LspTargetUri::Jar {
                jar_path,
                inner_path,
                ..
            } => {
                assert_eq!(jar_path, Path::new("/Users/dev/依赖/lib.jar"));
                assert_eq!(inner_path, "com/foo/测试.java");
            }
            other => panic!("unexpected variant: {other:?}"),
        }

        let jar_triple_slash = "jar:///opt/libs/a%20b.jar!//org/example/App.java";
        let jar_target2 = parse_lsp_uri(jar_triple_slash).expect("parse jar:/// uri");
        match jar_target2 {
            LspTargetUri::Jar {
                jar_path,
                inner_path,
                display_name,
                ..
            } => {
                assert_eq!(jar_path, Path::new("/opt/libs/a b.jar"));
                assert_eq!(inner_path, "org/example/App.java");
                assert_eq!(display_name, "App.java");
            }
            other => panic!("unexpected variant: {other:?}"),
        }

        assert!(parse_lsp_uri("unknown://foo/bar").is_none());
    }

    #[test]
    fn test_read_jar_entry_stored_deflate_bytecode_and_security() {
        let dir = TempDirGuard::new("jar");
        let jar_path = dir.0.join("sample.jar");

        let stored_src = "package com.demo;\n// 中文注释 Stored\npublic class A {}\n";
        let deflate_src = "package com.demo;\n// 中文注释 Deflate\npublic class B {}\n".repeat(16);
        let class_bytes = vec![0xCA, 0xFE, 0xBA, 0xBE, 0x00, 0x00, 0x00, 0x41];
        let invalid_utf8_class = vec![0x00, 0xFF, 0xFE, 0x80];
        let oversized_payload = vec![b'a'; MAX_JAR_ENTRY_BYTES + 128];
        let oversized_deflate = deflate_compress(&oversized_payload);

        let zip_bytes = build_zip_bytes(&[
            ZipEntrySpec {
                name: "com/demo/A.java",
                method: 0,
                compressed: stored_src.as_bytes().to_vec(),
                declared_uncompressed_size: stored_src.len() as u32,
                crc32: 0,
            },
            ZipEntrySpec {
                name: "com/demo/B.java",
                method: 8,
                compressed: deflate_compress(deflate_src.as_bytes()),
                declared_uncompressed_size: deflate_src.len() as u32,
                crc32: 0,
            },
            ZipEntrySpec {
                name: "com/demo/Compiled.class",
                method: 0,
                compressed: class_bytes,
                declared_uncompressed_size: 8,
                crc32: 0,
            },
            ZipEntrySpec {
                name: "com/demo/RawInvalid.class",
                method: 8,
                compressed: deflate_compress(&invalid_utf8_class),
                declared_uncompressed_size: invalid_utf8_class.len() as u32,
                crc32: 0,
            },
            ZipEntrySpec {
                name: "com/demo/TooBigHeader.txt",
                method: 0,
                compressed: b"x".to_vec(),
                declared_uncompressed_size: (MAX_JAR_ENTRY_BYTES + 1) as u32,
                crc32: 0,
            },
            ZipEntrySpec {
                name: "com/demo/ZipBomb.txt",
                method: 8,
                compressed: oversized_deflate,
                // Header claims 64 bytes, actual stream exceeds MAX_JAR_ENTRY_BYTES
                declared_uncompressed_size: 64,
                crc32: 0,
            },
        ]);
        std::fs::write(&jar_path, zip_bytes).expect("write jar");

        assert_eq!(
            read_jar_entry(&jar_path, "com/demo/A.java").expect("read stored"),
            stored_src
        );
        assert_eq!(
            read_jar_entry(&jar_path, "com/demo/B.java").expect("read deflate"),
            deflate_src
        );
        assert_eq!(
            read_jar_entry(&jar_path, "com/demo/Compiled.class").expect("read class magic"),
            CLASSFILE_FALLBACK_TEXT
        );
        assert_eq!(
            read_jar_entry(&jar_path, "com/demo/RawInvalid.class").expect("read invalid utf8 class"),
            CLASSFILE_FALLBACK_TEXT
        );

        let err_traversal = read_jar_entry(&jar_path, "com/../../etc/passwd").unwrap_err();
        assert!(err_traversal.to_string().contains(".."));
        assert!(read_jar_entry(&jar_path, "com\\demo\\A.java").is_err());
        assert!(read_jar_entry(&jar_path, "com/demo/A.java\0").is_err());

        assert!(read_jar_entry(&jar_path, "com/demo/TooBigHeader.txt").is_err());
        assert!(read_jar_entry(&jar_path, "com/demo/ZipBomb.txt").is_err());
        assert!(read_jar_entry(&jar_path, "com/demo/Missing.java").is_err());
    }

    #[test]
    fn test_utf16_and_char_column_roundtrip() {
        let line = "let 🚀 = \"中文\";";
        // 'l'(1) 'e'(2) 't'(3) ' '(4) '🚀'(5, 2 utf16) ' '(6) '='(7) ' '(8) '"'(9) '中'(10) '文'(11) '"'(12) ';'(13)
        for char_col in 1..=13 {
            let u16_col = char_col_1based_to_utf16_col(line, char_col);
            let back = utf16_col_0based_to_char_col_1based(line, u16_col);
            assert_eq!(back, char_col, "roundtrip failed for char_col={char_col}");
        }
        // '🚀' 位于 char_col=5 (0-based utf16=4)；其后的空格位于 char_col=6 (0-based utf16=6)
        assert_eq!(char_col_1based_to_utf16_col(line, 5), 4);
        assert_eq!(char_col_1based_to_utf16_col(line, 6), 6);
        assert_eq!(utf16_col_0based_to_char_col_1based(line, 6), 6);
        assert_eq!(char_col_1based_to_utf16_col(line, 11), 11);
        assert_eq!(utf16_col_0based_to_char_col_1based(line, 11), 11);
    }

    #[test]
    fn test_parse_location_hits_resolve_cols_and_links() {
        let dir = TempDirGuard::new("loc");
        let file_path = dir.0.join("Emoji.rs");
        std::fs::write(&file_path, "fn first() {}\nlet 🚀 = target_sym;\n")
            .expect("write source");
        let file_uri = path_to_uri_string(&file_path);

        let payload = json!([
            {
                "uri": file_uri,
                "range": {
                    "start": { "line": 1, "character": 9 },
                    "end": { "line": 1, "character": 19 }
                }
            },
            {
                "targetUri": "jdt://contents/rt.jar/java.lang/String.class?=demo",
                "targetRange": {
                    "start": { "line": 10, "character": 0 },
                    "end": { "line": 10, "character": 20 }
                },
                "targetSelectionRange": {
                    "start": { "line": 10, "character": 16 },
                    "end": { "line": 10, "character": 22 }
                }
            },
            {
                "uri": "jar:file:///opt/a.jar!/com/foo/Bar.java",
                "range": {
                    "start": { "line": 4, "character": 2 },
                    "end": { "line": 4, "character": 5 }
                }
            }
        ]);

        let mut hits = parse_location_hits(&payload);
        assert_eq!(hits.len(), 3);

        // 本地文件：line=2，UTF-16 col=9 ('t' of target_sym) 因 '🚀' 占 2 个 UTF-16 单元，字符列为 8+1=9（1-based）
        assert_eq!(hits[0].line, 2);
        assert_eq!(hits[0].col, 10);
        resolve_hit_char_columns(&mut hits[0], None);
        assert_eq!(hits[0].col, 9);
        assert_eq!(hits[0].end_col, 19);

        // JDT 虚拟 URI 保留并通过 line_text 修正（'🚀' 占 2 个 UTF-16 单元，使 "String" 从 UTF-16=16..22 变为字符列 16..22）
        assert!(hits[1].target.is_virtual());
        assert_eq!(hits[1].path, PathBuf::from("String.class"));
        assert_eq!(hits[1].col, 17);
        assert_eq!(hits[1].end_col, 23);
        resolve_hit_char_columns(&mut hits[1], Some("public final 🚀 String"));
        assert_eq!(hits[1].line, 11);
        assert_eq!(hits[1].col, 16);
        assert_eq!(hits[1].end_col, 22);

        // JAR 虚拟 URI 保留
        assert!(hits[2].target.is_virtual());
        assert_eq!(hits[2].path, PathBuf::from("Bar.java"));

        let links = hits_to_location_links(&hits);
        assert_eq!(links.len(), 3);
        assert_eq!(
            links[1].target_uri.as_str(),
            "jdt://contents/rt.jar/java.lang/String.class?=demo"
        );
        assert_eq!(
            links[2].target_uri.as_str(),
            "jar:file:///opt/a.jar!/com/foo/Bar.java"
        );
    }
}
