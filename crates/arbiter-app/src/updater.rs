use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
pub use arbiter_workspace::CURRENT_VERSION;
use arbiter_workspace::{AppFlavor, arbiter_home, atomic_write_bytes, current_app_flavor, is_test_flavor};
use serde::{Deserialize, Serialize};

pub const DEFAULT_GITHUB_REPO: &str = "zzhao5726/arbiter";

const RELEASE_SCAN_MAX_PAGES: usize = 10;
const TAG_PROBE_BATCH_SIZE: usize = 10;
const TAG_PROBE_ROUND_BUDGET: usize = 30;
const RATE_LIMIT_MIN_REMAINING: u64 = 5;
const PENDING_INTENT_TTL_SECS: i64 = 7 * 24 * 60 * 60;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReleaseChannel {
    #[default]
    Stable,
    #[serde(alias = "beta")]
    Preview,
    Test,
}

impl ReleaseChannel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stable => "正式版",
            Self::Preview => "预览版",
            Self::Test => "测试版",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedReleaseKind {
    Stable,
    Preview(u64),
    Test { slug: String, seq: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedReleaseTag {
    pub core: (u64, u64, u64),
    pub kind: ParsedReleaseKind,
}

pub fn parse_release_tag(tag: &str) -> Option<ParsedReleaseTag> {
    let trimmed = tag.trim().trim_start_matches(['v', 'V']);
    let (core_str, kind) = if let Some((c, rest)) = trimmed.split_once("-preview.") {
        if rest.is_empty() || !rest.bytes().all(|ch| ch.is_ascii_digit()) {
            return None;
        }
        (c, ParsedReleaseKind::Preview(rest.parse::<u64>().ok()?))
    } else if let Some((c, rest)) = trimmed.split_once("-test.") {
        let (slug, seq_str) = rest.rsplit_once('.')?;
        if slug.is_empty()
            || !slug
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-' || ch == b'_')
            || seq_str.is_empty()
            || !seq_str.bytes().all(|ch| ch.is_ascii_digit())
        {
            return None;
        }
        let seq = seq_str.parse::<u64>().ok()?;
        (
            c,
            ParsedReleaseKind::Test {
                slug: slug.to_string(),
                seq,
            },
        )
    } else {
        if trimmed.contains('-') {
            return None;
        }
        (trimmed, ParsedReleaseKind::Stable)
    };

    let mut parts = core_str.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }

    Some(ParsedReleaseTag {
        core: (major, minor, patch),
        kind,
    })
}

pub fn is_beta_version(ver: &str) -> bool {
    ver.trim().contains("-beta.")
}

pub fn is_preview_version(ver: &str) -> bool {
    matches!(
        parse_release_tag(ver).map(|p| p.kind),
        Some(ParsedReleaseKind::Preview(_))
    )
}

pub fn current_test_slug() -> Option<String> {
    match parse_release_tag(CURRENT_VERSION)?.kind {
        ParsedReleaseKind::Test { slug, .. } => Some(slug),
        _ => None,
    }
}

pub fn current_actual_channel() -> ReleaseChannel {
    if is_test_flavor() || current_test_slug().is_some() {
        ReleaseChannel::Test
    } else if is_preview_version(CURRENT_VERSION) || is_beta_version(CURRENT_VERSION) {
        ReleaseChannel::Preview
    } else {
        ReleaseChannel::Stable
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdaterConfig {
    #[serde(default = "default_true")]
    pub auto_check: bool,
    #[serde(default)]
    pub auto_download: bool,
    #[serde(default)]
    pub dismissed_tag: Option<String>,
    #[serde(default)]
    pub channel: ReleaseChannel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_v2: Option<ReleaseChannel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracked_test_slug: Option<String>,
}

impl Default for UpdaterConfig {
    fn default() -> Self {
        Self {
            auto_check: true,
            auto_download: false,
            dismissed_tag: None,
            channel: ReleaseChannel::Stable,
            channel_v2: None,
            tracked_test_slug: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingInstallIntent {
    pub target_tag: String,
    pub target_version: String,
    pub target_channel: ReleaseChannel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_test_slug: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallMode {
    /// 替换当前运行的自身应用（Standard 升级 Stable/Preview，或 Arbiter Test 升级自身）
    ReplaceSelf,
    /// 从 Standard 本体折叠菜单旁路安装独立 Arbiter Test（不覆盖且不退出当前本体）
    InstallSideBySideTest,
}

#[derive(Debug, Clone)]
pub enum InstallOutcome {
    /// macOS ReplaceSelf 原子替换 .app 完成：此时提交 updater.json 并走 UpdateRelaunch 保活重启
    ReplacedReadyToRelaunch { target_path: PathBuf },
    /// Windows ReplaceSelf 命中 *-setup.exe 或 *.zip（安装目录解析可写）
    #[allow(dead_code)]
    WindowsRelaunchReady { pkg_path: PathBuf },
    /// macOS / Windows (setup.exe /S) 旁路安装 Arbiter Test 完成
    SideBySideInstalled { app_path: PathBuf },
    /// Linux (.deb / .tar.gz)，或 Windows 旁路仅命中 .zip / 安装目录不可写降级
    ManualPackageReady {
        pkg_path: PathBuf,
        install_cmd: String,
        hint: String,
    },
}

#[derive(Debug, Clone)]
pub struct UpdateDownloadProgress {
    pub phase: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub speed_bps: u64,
}

pub fn format_bytes_human(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if (bytes as f64) >= MB {
        format!("{:.2} MB", (bytes as f64) / MB)
    } else if (bytes as f64) >= KB {
        format!("{:.1} KB", (bytes as f64) / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_speed_human(bps: u64) -> String {
    format!("{}/s", format_bytes_human(bps))
}

#[derive(Debug, Clone)]
pub struct ReleaseAssetInfo {
    pub name: String,
    pub browser_download_url: String,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub struct ReleaseCheckResult {
    pub channel: ReleaseChannel,
    pub current_version: String,
    pub latest_tag: String,
    #[allow(dead_code)]
    pub is_prerelease: bool,
    pub has_update: bool,
    pub blocked_reason: Option<String>,
    pub published_at: String,
    pub body: String,
    pub matched_asset: Option<ReleaseAssetInfo>,
    pub sha256_asset: Option<ReleaseAssetInfo>,
    pub empty_repo_hint: Option<String>,
    pub skipped_incomplete_count: usize,
    pub probe_truncated: bool,
    pub next_probe_cursor: Option<usize>,
    pub truncation_reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TestBranchReleaseSummary {
    pub slug: String,
    pub latest_tag: String,
    #[allow(dead_code)]
    pub candidate_tags: Vec<String>,
    #[allow(dead_code)]
    pub next_probe_offset: usize,
    pub core: (u64, u64, u64),
    pub seq: u64,
    pub published_at: String,
    #[allow(dead_code)]
    pub body: String,
    pub matched_asset: Option<ReleaseAssetInfo>,
    #[allow(dead_code)]
    pub sha256_asset: Option<ReleaseAssetInfo>,
    pub detail_hydrated: bool,
}

#[derive(Debug, Clone)]
pub struct TestReleaseListResult {
    pub items: Vec<TestBranchReleaseSummary>,
    pub skipped_incomplete_count: usize,
    pub probe_truncated: bool,
    #[allow(dead_code)]
    pub next_probe_cursor: Option<usize>,
    pub truncation_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GithubAssetRaw {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Debug, Deserialize)]
struct GithubReleaseRaw {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    assets: Vec<GithubAssetRaw>,
}

#[derive(Debug, Deserialize)]
struct GithubCompareRaw {
    #[serde(default)]
    status: String,
}

#[derive(Debug, Deserialize)]
struct GithubGitRefRaw {
    #[serde(rename = "ref")]
    git_ref: String,
}

struct GithubApiResponse {
    status: u16,
    body: String,
    next_link: Option<String>,
    rate_limit_remaining: Option<u64>,
}

fn updater_config_path() -> PathBuf {
    arbiter_home().join("updater.json")
}

fn updater_pending_path() -> PathBuf {
    arbiter_home().join("updater-pending.json")
}

fn current_unix_ts() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn normalize_version_str(ver: &str) -> &str {
    ver.trim().trim_start_matches(['v', 'V'])
}

pub fn load_updater_config() -> UpdaterConfig {
    let path = updater_config_path();
    let Ok(raw) = fs::read_to_string(path) else {
        return UpdaterConfig::default();
    };
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(&raw)
    else {
        return UpdaterConfig::default();
    };

    let auto_check = map
        .get("auto_check")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let auto_download = map
        .get("auto_download")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let dismissed_tag = map
        .get("dismissed_tag")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let tracked_test_slug = map
        .get("tracked_test_slug")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let channel_v2 = map
        .get("channel_v2")
        .and_then(|v| serde_json::from_value::<ReleaseChannel>(v.clone()).ok());
    let legacy_channel = map
        .get("channel")
        .and_then(|v| serde_json::from_value::<ReleaseChannel>(v.clone()).ok());
    let channel = channel_v2
        .or(legacy_channel)
        .unwrap_or(ReleaseChannel::Stable);

    UpdaterConfig {
        auto_check,
        auto_download,
        dismissed_tag,
        channel,
        channel_v2,
        tracked_test_slug,
    }
}

pub fn save_updater_config(cfg: &UpdaterConfig) -> Result<()> {
    #[derive(Serialize)]
    struct UpdaterConfigDisk<'a> {
        auto_check: bool,
        auto_download: bool,
        dismissed_tag: &'a Option<String>,
        channel: &'static str,
        channel_v2: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        tracked_test_slug: &'a Option<String>,
    }

    let (disk_channel, disk_channel_v2, disk_slug) = if is_test_flavor() {
        ("test", "test", cfg.tracked_test_slug.clone())
    } else {
        match cfg.channel {
            ReleaseChannel::Preview => ("beta", "preview", None),
            ReleaseChannel::Stable => ("stable", "stable", None),
            ReleaseChannel::Test => ("test", "test", cfg.tracked_test_slug.clone()),
        }
    };

    let payload = UpdaterConfigDisk {
        auto_check: cfg.auto_check,
        auto_download: cfg.auto_download,
        dismissed_tag: &cfg.dismissed_tag,
        channel: disk_channel,
        channel_v2: disk_channel_v2,
        tracked_test_slug: &disk_slug,
    };
    let bytes = serde_json::to_vec_pretty(&payload)?;
    atomic_write_bytes(&updater_config_path(), &bytes, false)
}

pub fn load_pending_install_intent() -> Option<PendingInstallIntent> {
    let raw = fs::read_to_string(updater_pending_path()).ok()?;
    serde_json::from_str::<PendingInstallIntent>(&raw).ok()
}

pub fn save_pending_install_intent(intent: &PendingInstallIntent) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(intent)?;
    atomic_write_bytes(&updater_pending_path(), &bytes, false)
}

pub fn clear_pending_install_intent() {
    let _ = fs::remove_file(updater_pending_path());
}

/// 启动期对账：仅在存在未过期 `updater-pending.json` 且目标版本与当前运行版本一致时提交 `updater.json` 并清除意图文件；
/// 其余场景不覆盖 `Standard` 偏好，仅 `Test` 风味在无 `pending` 时按 `current_test_slug()` 对齐。
pub fn reconcile_pending_install_intent() {
    let cur_ver = normalize_version_str(CURRENT_VERSION);
    let mut matched = false;
    let has_pending = if let Some(pending) = load_pending_install_intent() {
        let age = current_unix_ts().saturating_sub(pending.created_at);
        if age > PENDING_INTENT_TTL_SECS {
            clear_pending_install_intent();
            false
        } else if normalize_version_str(&pending.target_version) == cur_ver {
            let mut cfg = load_updater_config();
            if is_test_flavor() {
                cfg.channel = ReleaseChannel::Test;
                cfg.channel_v2 = Some(ReleaseChannel::Test);
                cfg.tracked_test_slug = pending.target_test_slug.clone().or_else(current_test_slug);
            } else {
                let target_ch = match pending.target_channel {
                    ReleaseChannel::Preview => ReleaseChannel::Preview,
                    _ => ReleaseChannel::Stable,
                };
                cfg.channel = target_ch;
                cfg.channel_v2 = Some(target_ch);
            }
            let _ = save_updater_config(&cfg);
            clear_pending_install_intent();
            matched = true;
            true
        } else {
            true
        }
    } else {
        false
    };

    if !matched && !has_pending && is_test_flavor() {
        let mut cfg = load_updater_config();
        let cur_slug = current_test_slug();
        let slug_needs_sync = cur_slug.is_some() && cfg.tracked_test_slug != cur_slug;
        if cfg.channel != ReleaseChannel::Test
            || cfg.channel_v2 != Some(ReleaseChannel::Test)
            || slug_needs_sync
        {
            cfg.channel = ReleaseChannel::Test;
            cfg.channel_v2 = Some(ReleaseChannel::Test);
            if cur_slug.is_some() {
                cfg.tracked_test_slug = cur_slug;
            }
            let _ = save_updater_config(&cfg);
        }
    }
}

fn parse_link_next(header_val: &str) -> Option<String> {
    for part in header_val.split(',') {
        let mut segments = part.split(';');
        let url_part = segments.next()?.trim();
        let is_next = segments.any(|s| {
            let trimmed = s.trim();
            trimmed == r#"rel="next""# || trimmed == "rel='next'" || trimmed == "rel=next"
        });
        if is_next
            && let Some(inner) = url_part.strip_prefix('<').and_then(|s| s.strip_suffix('>'))
            && !inner.is_empty()
        {
            return Some(inner.to_string());
        }
    }
    None
}

fn split_final_http_headers_and_body(raw: &str) -> (&str, &str) {
    let mut offset = 0;
    loop {
        let rest = &raw[offset..];
        let Some((sep_pos, sep_len)) = rest
            .find("\r\n\r\n")
            .map(|p| (p, 4))
            .into_iter()
            .chain(rest.find("\n\n").map(|p| (p, 2)))
            .min_by_key(|(p, _)| *p)
        else {
            return ("", rest);
        };

        let header_block = &rest[..sep_pos];
        let next_start = offset + sep_pos + sep_len;
        let first_line = header_block.lines().next().unwrap_or("");
        let status_code = first_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);

        let is_intermediate = (100..200).contains(&status_code) || (300..400).contains(&status_code);
        if is_intermediate && raw[next_start..].starts_with("HTTP/") {
            offset = next_start;
            continue;
        }
        return (header_block, &raw[next_start..]);
    }
}

fn github_api_get_with_headers(url: &str) -> Result<GithubApiResponse> {
    let out = Command::new("curl")
        .args([
            "-sS",
            "-L",
            "-i",
            "--connect-timeout",
            "8",
            "--max-time",
            "20",
            "-w",
            "\n%{http_code}",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: Arbiter-Desktop",
            url,
        ])
        .output()
        .context("请求更新接口失败")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!("网络请求 GitHub 失败: {}", stderr.trim());
    }
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let Some((raw_http, code_str)) = text.rsplit_once('\n') else {
        bail!("无法解析 GitHub HTTP 响应状态码");
    };
    let status: u16 = code_str.trim().parse().unwrap_or(0);
    let (headers_block, body_str) = split_final_http_headers_and_body(raw_http);

    let mut next_link = None;
    let mut rate_limit_remaining = None;
    for line in headers_block.lines() {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("link") {
                if let Some(next) = parse_link_next(val) {
                    next_link = Some(next);
                }
            } else if key.eq_ignore_ascii_case("x-ratelimit-remaining")
                && let Ok(n) = val.parse::<u64>()
            {
                rate_limit_remaining = Some(n);
            }
        }
    }

    Ok(GithubApiResponse {
        status,
        body: body_str.to_string(),
        next_link,
        rate_limit_remaining,
    })
}

fn asset_matches_flavor(name: &str, flavor: AppFlavor) -> bool {
    let low = name.to_ascii_lowercase();
    match flavor {
        AppFlavor::Standard => low.starts_with("arbiter-") && !low.starts_with("arbiter-test-"),
        AppFlavor::Test => low.starts_with("arbiter-test-"),
    }
}

fn pick_platform_asset_for_flavor(
    assets: &[GithubAssetRaw],
    expected_flavor: AppFlavor,
    mode: InstallMode,
) -> Option<ReleaseAssetInfo> {
    let effective_flavor = match mode {
        InstallMode::InstallSideBySideTest => AppFlavor::Test,
        InstallMode::ReplaceSelf => expected_flavor,
    };

    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;

    let priorities: Vec<&str> = match (os, arch) {
        ("macos", "aarch64") => vec![
            "macos-arm64.dmg",
            "arm64.dmg",
            "macos-arm64.tar.gz",
            "aarch64-apple-darwin.tar.gz",
            "macos-arm64.zip",
            ".dmg",
        ],
        ("macos", "x86_64") => vec![
            "macos-x86_64.dmg",
            "macos-x86_64.tar.gz",
            "x86_64-apple-darwin.tar.gz",
            ".dmg",
        ],
        ("linux", "x86_64") => vec!["linux-x86_64.deb", "linux-x86_64.tar.gz", "amd64.deb"],
        ("windows", _) => vec![
            "windows-x86_64-setup.exe",
            "-setup.exe",
            ".exe",
            "windows-x86_64.zip",
            ".zip",
        ],
        _ => vec![".tar.gz", ".zip"],
    };

    for pat in priorities {
        if let Some(found) = assets.iter().find(|a| {
            let low = a.name.to_ascii_lowercase();
            !low.ends_with(".sha256")
                && asset_matches_flavor(&a.name, effective_flavor)
                && low.contains(pat)
        }) {
            return Some(ReleaseAssetInfo {
                name: found.name.clone(),
                browser_download_url: found.browser_download_url.clone(),
                size: found.size,
            });
        }
    }
    None
}

fn is_installable_release_for_platform(
    rel: &GithubReleaseRaw,
    expected_flavor: AppFlavor,
    mode: InstallMode,
) -> bool {
    !rel.draft && pick_platform_asset_for_flavor(&rel.assets, expected_flavor, mode).is_some()
}

fn build_sha256_asset(
    rel: &GithubReleaseRaw,
    matched_asset: &Option<ReleaseAssetInfo>,
) -> Option<ReleaseAssetInfo> {
    matched_asset.as_ref().and_then(|m| {
        let target_name = format!("{}.sha256", m.name);
        rel.assets
            .iter()
            .find(|a| a.name == target_name)
            .or_else(|| {
                rel.assets.iter().find(|a| {
                    a.name.eq_ignore_ascii_case("SHA256SUMS.txt")
                        || a.name.eq_ignore_ascii_case("SHA256SUMS")
                })
            })
            .map(|a| ReleaseAssetInfo {
                name: a.name.clone(),
                browser_download_url: a.browser_download_url.clone(),
                size: a.size,
            })
    })
}

fn is_rate_limit_blocked(resp: &GithubApiResponse) -> bool {
    (resp.status == 403 || resp.status == 429) && resp.rate_limit_remaining == Some(0)
}

fn rate_limit_low(remaining: Option<u64>) -> bool {
    remaining.is_some_and(|r| r <= RATE_LIMIT_MIN_REMAINING)
}

struct ReleasesScanWindow {
    by_tag: HashMap<String, GithubReleaseRaw>,
    exhausted_all: bool,
    rate_limited: bool,
    rate_limit_remaining: Option<u64>,
}

fn fetch_releases_scan_window(
    repo: &str,
    max_pages: usize,
    initial_remaining: Option<u64>,
) -> Result<ReleasesScanWindow> {
    let mut by_tag = HashMap::new();
    let mut next_url = Some(format!(
        "https://api.github.com/repos/{repo}/releases?per_page=100"
    ));
    let mut remaining = initial_remaining;
    let mut page_count = 0usize;

    while let Some(url) = next_url.take() {
        if rate_limit_low(remaining) {
            return Ok(ReleasesScanWindow {
                by_tag,
                exhausted_all: false,
                rate_limited: true,
                rate_limit_remaining: remaining,
            });
        }
        if page_count >= max_pages {
            return Ok(ReleasesScanWindow {
                by_tag,
                exhausted_all: false,
                rate_limited: false,
                rate_limit_remaining: remaining,
            });
        }

        let resp = github_api_get_with_headers(&url)?;
        if resp.rate_limit_remaining.is_some() {
            remaining = resp.rate_limit_remaining;
        }
        if is_rate_limit_blocked(&resp) {
            return Ok(ReleasesScanWindow {
                by_tag,
                exhausted_all: false,
                rate_limited: true,
                rate_limit_remaining: remaining,
            });
        }
        if resp.status == 404 {
            bail!("仓库不存在或无法访问 (HTTP 404)");
        }
        if resp.status != 200 {
            bail!("GitHub API 返回 HTTP {}: {}", resp.status, resp.body);
        }

        let items: Vec<GithubReleaseRaw> =
            serde_json::from_str(&resp.body).context("解析 GitHub releases 列表失败")?;
        let item_len = items.len();
        for item in items {
            by_tag.insert(item.tag_name.clone(), item);
        }
        page_count += 1;

        if item_len < 100 || resp.next_link.is_none() {
            return Ok(ReleasesScanWindow {
                by_tag,
                exhausted_all: true,
                rate_limited: false,
                rate_limit_remaining: remaining,
            });
        }
        next_url = resp.next_link;
    }

    Ok(ReleasesScanWindow {
        by_tag,
        exhausted_all: true,
        rate_limited: false,
        rate_limit_remaining: remaining,
    })
}

fn fetch_matching_v_tags(repo: &str) -> Result<(Vec<String>, Option<u64>, bool)> {
    let url = format!("https://api.github.com/repos/{repo}/git/matching-refs/tags/v");
    let resp = github_api_get_with_headers(&url)?;
    let remaining = resp.rate_limit_remaining;
    if is_rate_limit_blocked(&resp) {
        return Ok((Vec::new(), remaining, true));
    }
    if resp.status == 404 {
        return Ok((Vec::new(), remaining, false));
    }
    if resp.status != 200 {
        bail!(
            "获取 GitHub Tag 列表失败 (HTTP {}): {}",
            resp.status,
            resp.body
        );
    }
    let refs: Vec<GithubGitRefRaw> =
        serde_json::from_str(&resp.body).context("解析 GitHub matching-refs 响应失败")?;
    let tags = refs
        .into_iter()
        .filter_map(|r| r.git_ref.strip_prefix("refs/tags/").map(ToString::to_string))
        .collect();
    Ok((tags, remaining, false))
}

#[derive(Debug)]
struct ProbeCandidatesOutcome {
    release: Option<GithubReleaseRaw>,
    skipped_incomplete_count: usize,
    probe_truncated: bool,
    next_probe_cursor: Option<usize>,
    truncation_reason: Option<String>,
}

fn probe_descending_candidates<F>(
    repo: &str,
    candidates: &[String],
    start_cursor: usize,
    scan_window: Option<&ReleasesScanWindow>,
    mut remaining_rate: Option<u64>,
    is_valid_target: F,
) -> Result<ProbeCandidatesOutcome>
where
    F: Fn(&GithubReleaseRaw) -> bool,
{
    let mut skipped_incomplete_count = 0usize;
    let mut probes_used = 0usize;
    let mut idx = start_cursor;
    let exhausted_all = scan_window.is_some_and(|w| w.exhausted_all);

    while idx < candidates.len() {
        let batch_end = (idx + TAG_PROBE_BATCH_SIZE).min(candidates.len());
        while idx < batch_end {
            let tag = &candidates[idx];
            if let Some(window) = scan_window
                && let Some(rel) = window.by_tag.get(tag)
            {
                if is_valid_target(rel) {
                    return Ok(ProbeCandidatesOutcome {
                        release: Some(GithubReleaseRaw {
                            tag_name: rel.tag_name.clone(),
                            draft: rel.draft,
                            prerelease: rel.prerelease,
                            published_at: rel.published_at.clone(),
                            body: rel.body.clone(),
                            assets: rel
                                .assets
                                .iter()
                                .map(|a| GithubAssetRaw {
                                    name: a.name.clone(),
                                    browser_download_url: a.browser_download_url.clone(),
                                    size: a.size,
                                })
                                .collect(),
                        }),
                        skipped_incomplete_count,
                        probe_truncated: false,
                        next_probe_cursor: None,
                        truncation_reason: None,
                    });
                }
                skipped_incomplete_count += 1;
                idx += 1;
                continue;
            }

            if exhausted_all {
                skipped_incomplete_count += 1;
                idx += 1;
                continue;
            }

            if rate_limit_low(remaining_rate) {
                let left = remaining_rate.unwrap_or(0);
                return Ok(ProbeCandidatesOutcome {
                    release: None,
                    skipped_incomplete_count,
                    probe_truncated: true,
                    next_probe_cursor: Some(idx),
                    truncation_reason: Some(format!(
                        "已跳过 {skipped_incomplete_count} 个未完成或缺少本平台资产的候选版本，因 GitHub API 剩余配额偏低（剩余 {left} 次）已暂停探测"
                    )),
                });
            }

            if probes_used >= TAG_PROBE_ROUND_BUDGET {
                return Ok(ProbeCandidatesOutcome {
                    release: None,
                    skipped_incomplete_count,
                    probe_truncated: true,
                    next_probe_cursor: Some(idx),
                    truncation_reason: Some(format!(
                        "已跳过 {skipped_incomplete_count} 个未完成或缺少本平台资产的候选版本，触及单轮探测上限（{TAG_PROBE_ROUND_BUDGET} 次）"
                    )),
                });
            }

            let tag_url = format!("https://api.github.com/repos/{repo}/releases/tags/{tag}");
            let resp = github_api_get_with_headers(&tag_url)?;
            probes_used += 1;
            if resp.rate_limit_remaining.is_some() {
                remaining_rate = resp.rate_limit_remaining;
            }

            if is_rate_limit_blocked(&resp) {
                return Ok(ProbeCandidatesOutcome {
                    release: None,
                    skipped_incomplete_count,
                    probe_truncated: true,
                    next_probe_cursor: Some(idx),
                    truncation_reason: Some(format!(
                        "已跳过 {skipped_incomplete_count} 个候选版本，触及 GitHub API 速率限制（HTTP {}）",
                        resp.status
                    )),
                });
            }

            if resp.status == 200 {
                let rel: GithubReleaseRaw = serde_json::from_str(&resp.body)
                    .with_context(|| format!("解析 GitHub release ({tag}) JSON 失败"))?;
                if is_valid_target(&rel) {
                    return Ok(ProbeCandidatesOutcome {
                        release: Some(rel),
                        skipped_incomplete_count,
                        probe_truncated: false,
                        next_probe_cursor: None,
                        truncation_reason: None,
                    });
                }
                skipped_incomplete_count += 1;
            } else if resp.status == 404 {
                skipped_incomplete_count += 1;
            } else {
                bail!(
                    "查询版本 {tag} 失败 (HTTP {}): {}",
                    resp.status,
                    resp.body
                );
            }

            idx += 1;
        }
    }

    if scan_window.is_some_and(|w| w.rate_limited) {
        return Ok(ProbeCandidatesOutcome {
            release: None,
            skipped_incomplete_count,
            probe_truncated: true,
            next_probe_cursor: Some(idx.min(candidates.len())),
            truncation_reason: Some(format!(
                "已跳过 {skipped_incomplete_count} 个未完成或缺少本平台资产的候选版本，因 GitHub API 配额保护已暂停"
            )),
        });
    }

    Ok(ProbeCandidatesOutcome {
        release: None,
        skipped_incomplete_count,
        probe_truncated: false,
        next_probe_cursor: None,
        truncation_reason: None,
    })
}

fn check_ancestry_update_gate(repo: &str, target_tag: &str) -> (bool, Option<String>) {
    let current_clean = normalize_version_str(CURRENT_VERSION);
    let current_tag = format!("v{current_clean}");
    if target_tag == current_tag {
        return (false, None);
    }

    let compare_url =
        format!("https://api.github.com/repos/{repo}/compare/{current_tag}...{target_tag}");
    match github_api_get_with_headers(&compare_url) {
        Ok(resp) if resp.status == 200 => match serde_json::from_str::<GithubCompareRaw>(&resp.body)
        {
            Ok(cmp) => match cmp.status.as_str() {
                "ahead" | "identical" => (true, None),
                "behind" => (
                    false,
                    Some(format!(
                        "目标版本 {target_tag} 代码早于当前版本 v{CURRENT_VERSION}，禁止降级或回退"
                    )),
                ),
                "diverged" => (
                    false,
                    Some(format!(
                        "目标版本 {target_tag} 未包含当前版本 v{CURRENT_VERSION} 的代码变更，已阻止切换"
                    )),
                ),
                other => (
                    false,
                    Some(format!(
                        "无法确认目标版本 {target_tag} 与当前版本 v{CURRENT_VERSION} 的代码包含关系（状态: {other}），已保守阻止"
                    )),
                ),
            },
            Err(e) => (
                false,
                Some(format!(
                    "解析版本代码包含关系响应失败，已保守阻止切换到 {target_tag}: {e}"
                )),
            ),
        },
        Ok(resp) => (
            false,
            Some(format!(
                "校验代码包含关系失败（HTTP {}，{current_tag}...{target_tag}），已保守阻止切换",
                resp.status
            )),
        ),
        Err(e) => (
            false,
            Some(format!(
                "校验代码包含关系网络请求失败，已保守阻止切换到 {target_tag}: {e}"
            )),
        ),
    }
}

fn resolve_latest_stable_core_from_window(
    latest_resp_release: Option<&GithubReleaseRaw>,
    window: &ReleasesScanWindow,
) -> Option<(u64, u64, u64)> {
    if let Some(rel) = latest_resp_release
        && !rel.draft
        && !rel.prerelease
        && let Some(ParsedReleaseTag {
            core,
            kind: ParsedReleaseKind::Stable,
        }) = parse_release_tag(&rel.tag_name)
    {
        return Some(core);
    }

    window
        .by_tag
        .values()
        .filter_map(|rel| {
            if rel.draft || rel.prerelease {
                return None;
            }
            match parse_release_tag(&rel.tag_name)? {
                ParsedReleaseTag {
                    core,
                    kind: ParsedReleaseKind::Stable,
                } => Some(core),
                _ => None,
            }
        })
        .max()
}

fn empty_result_with_truncation(
    channel: ReleaseChannel,
    skipped_incomplete_count: usize,
    probe_truncated: bool,
    next_probe_cursor: Option<usize>,
    truncation_reason: Option<String>,
    empty_repo_hint: Option<String>,
) -> ReleaseCheckResult {
    ReleaseCheckResult {
        channel,
        current_version: CURRENT_VERSION.to_string(),
        latest_tag: format!("v{}", normalize_version_str(CURRENT_VERSION)),
        is_prerelease: channel != ReleaseChannel::Stable,
        has_update: false,
        blocked_reason: None,
        published_at: String::new(),
        body: String::new(),
        matched_asset: None,
        sha256_asset: None,
        empty_repo_hint: if probe_truncated {
            None
        } else {
            empty_repo_hint
        },
        skipped_incomplete_count,
        probe_truncated,
        next_probe_cursor,
        truncation_reason,
    }
}

pub fn check_latest_release(channel: ReleaseChannel) -> Result<ReleaseCheckResult> {
    check_latest_release_with_cursor(channel, None, 0)
}

pub fn check_latest_test_release(
    target_slug: &str,
    probe_cursor: usize,
) -> Result<ReleaseCheckResult> {
    check_latest_release_with_cursor(ReleaseChannel::Test, Some(target_slug), probe_cursor)
}

pub fn check_latest_release_with_cursor(
    channel: ReleaseChannel,
    target_test_slug: Option<&str>,
    probe_cursor: usize,
) -> Result<ReleaseCheckResult> {
    let repo = DEFAULT_GITHUB_REPO;

    match channel {
        ReleaseChannel::Stable => check_stable_release_with_cursor(repo, probe_cursor),
        ReleaseChannel::Preview => check_preview_release_with_cursor(repo, probe_cursor),
        ReleaseChannel::Test => {
            let resolved_slug = target_test_slug
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| load_updater_config().tracked_test_slug)
                .or_else(current_test_slug);
            let Some(slug) = resolved_slug else {
                return Ok(empty_result_with_truncation(
                    ReleaseChannel::Test,
                    0,
                    false,
                    None,
                    None,
                    Some("当前未指定跟踪的需求测试线".to_string()),
                ));
            };
            check_test_release_for_slug(repo, &slug, probe_cursor)
        }
    }
}

fn check_stable_release_with_cursor(
    repo: &str,
    probe_cursor: usize,
) -> Result<ReleaseCheckResult> {
    let mut initial_skipped = 0usize;
    let mut remaining_rate = None;

    if probe_cursor == 0 {
        let latest_url = format!("https://api.github.com/repos/{repo}/releases/latest");
        let resp = github_api_get_with_headers(&latest_url)?;
        remaining_rate = resp.rate_limit_remaining;

        if is_rate_limit_blocked(&resp) {
            return Ok(empty_result_with_truncation(
                ReleaseChannel::Stable,
                0,
                true,
                Some(0),
                Some(format!(
                    "触及 GitHub API 速率限制（HTTP {}），请稍后继续探测",
                    resp.status
                )),
                None,
            ));
        }

        if resp.status == 200 {
            let rel: GithubReleaseRaw = serde_json::from_str(&resp.body)
                .context("解析 GitHub latest release JSON 失败")?;
            if !rel.draft
                && !rel.prerelease
                && matches!(
                    parse_release_tag(&rel.tag_name),
                    Some(ParsedReleaseTag {
                        kind: ParsedReleaseKind::Stable,
                        ..
                    })
                )
            {
                if is_installable_release_for_platform(
                    &rel,
                    AppFlavor::Standard,
                    InstallMode::ReplaceSelf,
                ) {
                    return finalize_mainline_result(repo, ReleaseChannel::Stable, rel, 0);
                }
                initial_skipped += 1;
            }
        } else if resp.status != 404 {
            bail!("GitHub API 返回 HTTP {}: {}", resp.status, resp.body);
        }
    }

    let (all_tags, tags_rate, tags_rate_limited) = fetch_matching_v_tags(repo)?;
    if tags_rate.is_some() {
        remaining_rate = tags_rate;
    }
    if tags_rate_limited {
        return Ok(empty_result_with_truncation(
            ReleaseChannel::Stable,
            initial_skipped,
            true,
            Some(probe_cursor),
            Some("获取版本引用列表时触及 GitHub API 速率限制，请稍后继续探测".to_string()),
            None,
        ));
    }

    let mut stable_candidates: Vec<((u64, u64, u64), String)> = all_tags
        .into_iter()
        .filter_map(|tag| match parse_release_tag(&tag)? {
            ParsedReleaseTag {
                core,
                kind: ParsedReleaseKind::Stable,
            } => Some((core, tag)),
            _ => None,
        })
        .collect();
    stable_candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let candidate_tags: Vec<String> = stable_candidates.into_iter().map(|(_, t)| t).collect();

    if candidate_tags.is_empty() {
        return Ok(empty_result_with_truncation(
            ReleaseChannel::Stable,
            initial_skipped,
            false,
            None,
            None,
            Some("暂无正式版安装包".to_string()),
        ));
    }

    let scan_window = if probe_cursor == 0 {
        let w = fetch_releases_scan_window(repo, RELEASE_SCAN_MAX_PAGES, remaining_rate)?;
        if w.rate_limit_remaining.is_some() {
            remaining_rate = w.rate_limit_remaining;
        }
        Some(w)
    } else {
        None
    };

    let outcome = probe_descending_candidates(
        repo,
        &candidate_tags,
        probe_cursor,
        scan_window.as_ref(),
        remaining_rate,
        |rel| {
            !rel.prerelease
                && matches!(
                    parse_release_tag(&rel.tag_name),
                    Some(ParsedReleaseTag {
                        kind: ParsedReleaseKind::Stable,
                        ..
                    })
                )
                && is_installable_release_for_platform(
                    rel,
                    AppFlavor::Standard,
                    InstallMode::ReplaceSelf,
                )
        },
    )?;

    let total_skipped = initial_skipped.max(outcome.skipped_incomplete_count);
    if let Some(rel) = outcome.release {
        return finalize_mainline_result(repo, ReleaseChannel::Stable, rel, total_skipped);
    }

    Ok(empty_result_with_truncation(
        ReleaseChannel::Stable,
        total_skipped,
        outcome.probe_truncated,
        outcome.next_probe_cursor,
        outcome.truncation_reason,
        Some("暂无正式版安装包".to_string()),
    ))
}

fn check_preview_release_with_cursor(
    repo: &str,
    probe_cursor: usize,
) -> Result<ReleaseCheckResult> {
    let mut remaining_rate = None;
    let mut latest_stable_rel: Option<GithubReleaseRaw> = None;

    let latest_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let latest_resp = github_api_get_with_headers(&latest_url)?;
    if latest_resp.rate_limit_remaining.is_some() {
        remaining_rate = latest_resp.rate_limit_remaining;
    }
    if is_rate_limit_blocked(&latest_resp) {
        return Ok(empty_result_with_truncation(
            ReleaseChannel::Preview,
            0,
            true,
            Some(probe_cursor),
            Some(format!(
                "确定正式版基线时触及 GitHub API 速率限制（HTTP {}），请稍后继续探测",
                latest_resp.status
            )),
            None,
        ));
    }
    if latest_resp.status == 200 {
        latest_stable_rel = serde_json::from_str::<GithubReleaseRaw>(&latest_resp.body).ok();
    } else if latest_resp.status != 404 {
        bail!(
            "GitHub API 返回 HTTP {}: {}",
            latest_resp.status,
            latest_resp.body
        );
    }

    let (all_tags, tags_rate, tags_rate_limited) = fetch_matching_v_tags(repo)?;
    if tags_rate.is_some() {
        remaining_rate = tags_rate;
    }
    if tags_rate_limited {
        return Ok(empty_result_with_truncation(
            ReleaseChannel::Preview,
            0,
            true,
            Some(probe_cursor),
            Some("获取预览版引用列表时触及 GitHub API 速率限制，请稍后继续探测".to_string()),
            None,
        ));
    }

    let scan_window = if probe_cursor == 0 || latest_stable_rel.is_none() {
        let w = fetch_releases_scan_window(repo, RELEASE_SCAN_MAX_PAGES, remaining_rate)?;
        if w.rate_limit_remaining.is_some() {
            remaining_rate = w.rate_limit_remaining;
        }
        Some(w)
    } else {
        None
    };

    let latest_stable_core = match (&latest_stable_rel, &scan_window) {
        (Some(rel), None)
            if !rel.draft
                && !rel.prerelease
                && matches!(
                    parse_release_tag(&rel.tag_name),
                    Some(ParsedReleaseTag {
                        kind: ParsedReleaseKind::Stable,
                        ..
                    })
                ) =>
        {
            parse_release_tag(&rel.tag_name).map(|p| p.core)
        }
        (_, Some(w)) => resolve_latest_stable_core_from_window(latest_stable_rel.as_ref(), w),
        _ => None,
    };

    let mut preview_candidates: Vec<((u64, u64, u64, u64), String)> = all_tags
        .into_iter()
        .filter_map(|tag| match parse_release_tag(&tag)? {
            ParsedReleaseTag {
                core,
                kind: ParsedReleaseKind::Preview(seq),
            } => {
                if let Some(st_core) = latest_stable_core
                    && core <= st_core
                {
                    return None;
                }
                Some(((core.0, core.1, core.2, seq), tag))
            }
            _ => None,
        })
        .collect();
    preview_candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let candidate_tags: Vec<String> = preview_candidates.into_iter().map(|(_, t)| t).collect();

    if candidate_tags.is_empty() {
        let hint = match latest_stable_core {
            Some(c) => format!("当前正式版 v{}.{}.{} 暂无更新的预览版", c.0, c.1, c.2),
            None => "暂无预览版安装包".to_string(),
        };
        return Ok(empty_result_with_truncation(
            ReleaseChannel::Preview,
            0,
            false,
            None,
            None,
            Some(hint),
        ));
    }

    let probe_window = if probe_cursor == 0 {
        scan_window.as_ref()
    } else {
        None
    };

    let outcome = probe_descending_candidates(
        repo,
        &candidate_tags,
        probe_cursor,
        probe_window,
        remaining_rate,
        |rel| {
            matches!(
                parse_release_tag(&rel.tag_name),
                Some(ParsedReleaseTag {
                    kind: ParsedReleaseKind::Preview(_),
                    ..
                })
            ) && is_installable_release_for_platform(
                rel,
                AppFlavor::Standard,
                InstallMode::ReplaceSelf,
            )
        },
    )?;

    if let Some(rel) = outcome.release {
        return finalize_mainline_result(
            repo,
            ReleaseChannel::Preview,
            rel,
            outcome.skipped_incomplete_count,
        );
    }

    let hint = match latest_stable_core {
        Some(c) => format!("当前正式版 v{}.{}.{} 暂无更新的预览版", c.0, c.1, c.2),
        None => "暂无预览版安装包".to_string(),
    };
    Ok(empty_result_with_truncation(
        ReleaseChannel::Preview,
        outcome.skipped_incomplete_count,
        outcome.probe_truncated,
        outcome.next_probe_cursor,
        outcome.truncation_reason,
        Some(hint),
    ))
}

fn finalize_mainline_result(
    repo: &str,
    channel: ReleaseChannel,
    rel: GithubReleaseRaw,
    skipped_incomplete_count: usize,
) -> Result<ReleaseCheckResult> {
    let matched_asset =
        pick_platform_asset_for_flavor(&rel.assets, AppFlavor::Standard, InstallMode::ReplaceSelf);
    let sha256_asset = build_sha256_asset(&rel, &matched_asset);
    let (has_update, blocked_reason) = check_ancestry_update_gate(repo, &rel.tag_name);

    Ok(ReleaseCheckResult {
        channel,
        current_version: CURRENT_VERSION.to_string(),
        latest_tag: rel.tag_name,
        is_prerelease: rel.prerelease,
        has_update,
        blocked_reason,
        published_at: rel.published_at,
        body: rel.body,
        matched_asset,
        sha256_asset,
        empty_repo_hint: None,
        skipped_incomplete_count,
        probe_truncated: false,
        next_probe_cursor: None,
        truncation_reason: None,
    })
}

fn check_test_release_for_slug(
    repo: &str,
    target_slug: &str,
    probe_cursor: usize,
) -> Result<ReleaseCheckResult> {
    let (all_tags, mut remaining_rate, tags_rate_limited) = fetch_matching_v_tags(repo)?;
    if tags_rate_limited {
        return Ok(empty_result_with_truncation(
            ReleaseChannel::Test,
            0,
            true,
            Some(probe_cursor),
            Some("获取测试版引用列表时触及 GitHub API 速率限制，请稍后继续探测".to_string()),
            None,
        ));
    }

    let mut test_candidates: Vec<((u64, u64, u64, u64), String)> = all_tags
        .into_iter()
        .filter_map(|tag| match parse_release_tag(&tag)? {
            ParsedReleaseTag {
                core,
                kind: ParsedReleaseKind::Test { slug, seq },
            } if slug == target_slug => Some(((core.0, core.1, core.2, seq), tag)),
            _ => None,
        })
        .collect();
    test_candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let candidate_tags: Vec<String> = test_candidates.into_iter().map(|(_, t)| t).collect();

    if candidate_tags.is_empty() {
        return Ok(empty_result_with_truncation(
            ReleaseChannel::Test,
            0,
            false,
            None,
            None,
            Some(format!("需求测试线 {target_slug} 暂无可用安装包")),
        ));
    }

    let scan_window = if probe_cursor == 0 {
        let w = fetch_releases_scan_window(repo, RELEASE_SCAN_MAX_PAGES, remaining_rate)?;
        if w.rate_limit_remaining.is_some() {
            remaining_rate = w.rate_limit_remaining;
        }
        Some(w)
    } else {
        None
    };

    let outcome = probe_descending_candidates(
        repo,
        &candidate_tags,
        probe_cursor,
        scan_window.as_ref(),
        remaining_rate,
        |rel| {
            matches!(
                parse_release_tag(&rel.tag_name),
                Some(ParsedReleaseTag {
                    kind: ParsedReleaseKind::Test { ref slug, .. },
                    ..
                }) if slug == target_slug
            ) && is_installable_release_for_platform(rel, AppFlavor::Test, InstallMode::ReplaceSelf)
        },
    )?;

    if let Some(rel) = outcome.release {
        let matched_asset =
            pick_platform_asset_for_flavor(&rel.assets, AppFlavor::Test, InstallMode::ReplaceSelf);
        let sha256_asset = build_sha256_asset(&rel, &matched_asset);

        let has_update = match (
            parse_release_tag(CURRENT_VERSION),
            parse_release_tag(&rel.tag_name),
        ) {
            (
                Some(ParsedReleaseTag {
                    core: cur_core,
                    kind:
                        ParsedReleaseKind::Test {
                            slug: cur_slug,
                            seq: cur_seq,
                        },
                }),
                Some(ParsedReleaseTag {
                    core: tgt_core,
                    kind:
                        ParsedReleaseKind::Test {
                            slug: tgt_slug,
                            seq: tgt_seq,
                        },
                }),
            ) if cur_slug == tgt_slug => (tgt_core, tgt_seq) > (cur_core, cur_seq),
            _ => true,
        };

        return Ok(ReleaseCheckResult {
            channel: ReleaseChannel::Test,
            current_version: CURRENT_VERSION.to_string(),
            latest_tag: rel.tag_name,
            is_prerelease: rel.prerelease,
            has_update,
            blocked_reason: None,
            published_at: rel.published_at,
            body: rel.body,
            matched_asset,
            sha256_asset,
            empty_repo_hint: None,
            skipped_incomplete_count: outcome.skipped_incomplete_count,
            probe_truncated: false,
            next_probe_cursor: None,
            truncation_reason: None,
        });
    }

    Ok(empty_result_with_truncation(
        ReleaseChannel::Test,
        outcome.skipped_incomplete_count,
        outcome.probe_truncated,
        outcome.next_probe_cursor,
        outcome.truncation_reason,
        Some(format!("需求测试线 {target_slug} 暂无可安装版本")),
    ))
}

pub fn list_test_releases() -> Result<TestReleaseListResult> {
    let repo = DEFAULT_GITHUB_REPO;
    let (all_tags, remaining_rate, tags_rate_limited) = fetch_matching_v_tags(repo)?;
    if tags_rate_limited {
        return Ok(TestReleaseListResult {
            items: Vec::new(),
            skipped_incomplete_count: 0,
            probe_truncated: true,
            next_probe_cursor: Some(0),
            truncation_reason: Some(
                "获取需求测试线引用列表时触及 GitHub API 速率限制，请稍后重试".to_string(),
            ),
        });
    }

    struct RawCandidate {
        core: (u64, u64, u64),
        seq: u64,
        tag: String,
    }

    let mut grouped: BTreeMap<String, Vec<RawCandidate>> = BTreeMap::new();
    for tag in all_tags {
        if let Some(ParsedReleaseTag {
            core,
            kind: ParsedReleaseKind::Test { slug, seq },
        }) = parse_release_tag(&tag)
        {
            grouped
                .entry(slug)
                .or_default()
                .push(RawCandidate { core, seq, tag });
        }
    }

    if grouped.is_empty() {
        return Ok(TestReleaseListResult {
            items: Vec::new(),
            skipped_incomplete_count: 0,
            probe_truncated: false,
            next_probe_cursor: None,
            truncation_reason: None,
        });
    }

    for list in grouped.values_mut() {
        list.sort_by(|a, b| {
            (b.core, b.seq)
                .cmp(&(a.core, a.seq))
                .then_with(|| b.tag.cmp(&a.tag))
        });
    }

    // 沿 Link 翻页扫描最多 10 页，全部 slug 补齐即早停
    let mut by_tag: HashMap<String, GithubReleaseRaw> = HashMap::new();
    let mut next_url = Some(format!(
        "https://api.github.com/repos/{repo}/releases?per_page=100"
    ));
    let mut remaining = remaining_rate;
    let mut page_count = 0usize;
    let mut exhausted_all = false;
    let mut rate_limited = false;

    while let Some(url) = next_url.take() {
        if rate_limit_low(remaining) {
            rate_limited = true;
            break;
        }
        if page_count >= RELEASE_SCAN_MAX_PAGES {
            break;
        }
        let resp = github_api_get_with_headers(&url)?;
        if resp.rate_limit_remaining.is_some() {
            remaining = resp.rate_limit_remaining;
        }
        if is_rate_limit_blocked(&resp) {
            rate_limited = true;
            break;
        }
        if resp.status == 404 {
            bail!("仓库不存在或无法访问 (HTTP 404)");
        }
        if resp.status != 200 {
            bail!("GitHub API 返回 HTTP {}: {}", resp.status, resp.body);
        }
        let page_items: Vec<GithubReleaseRaw> =
            serde_json::from_str(&resp.body).context("解析 GitHub releases 列表失败")?;
        let page_len = page_items.len();
        for rel in page_items {
            by_tag.insert(rel.tag_name.clone(), rel);
        }
        page_count += 1;

        let all_hydrated = grouped.values().all(|cands| {
            cands.iter().any(|c| {
                by_tag.get(&c.tag).is_some_and(|rel| {
                    is_installable_release_for_platform(
                        rel,
                        AppFlavor::Test,
                        InstallMode::InstallSideBySideTest,
                    )
                })
            })
        });
        if all_hydrated {
            exhausted_all = page_len < 100 || resp.next_link.is_none();
            break;
        }

        if page_len < 100 || resp.next_link.is_none() {
            exhausted_all = true;
            break;
        }
        next_url = resp.next_link;
    }

    let mut items = Vec::with_capacity(grouped.len());
    let mut skipped_incomplete_count = 0usize;
    let mut has_unhydrated_cold_line = false;

    for (slug, cands) in grouped {
        let candidate_tags: Vec<String> = cands.iter().map(|c| c.tag.clone()).collect();
        let top = &cands[0];
        let mut hydrated_summary: Option<TestBranchReleaseSummary> = None;
        let mut next_probe_offset = 0usize;

        for (idx, cand) in cands.iter().enumerate() {
            if let Some(rel) = by_tag.get(&cand.tag) {
                if is_installable_release_for_platform(
                    rel,
                    AppFlavor::Test,
                    InstallMode::InstallSideBySideTest,
                ) {
                    let matched_asset = pick_platform_asset_for_flavor(
                        &rel.assets,
                        AppFlavor::Test,
                        InstallMode::InstallSideBySideTest,
                    );
                    let sha256_asset = build_sha256_asset(rel, &matched_asset);
                    hydrated_summary = Some(TestBranchReleaseSummary {
                        slug: slug.clone(),
                        latest_tag: rel.tag_name.clone(),
                        candidate_tags: candidate_tags.clone(),
                        next_probe_offset: idx + 1,
                        core: cand.core,
                        seq: cand.seq,
                        published_at: rel.published_at.clone(),
                        body: rel.body.clone(),
                        matched_asset,
                        sha256_asset,
                        detail_hydrated: true,
                    });
                    break;
                }
                skipped_incomplete_count += 1;
                next_probe_offset = idx + 1;
            } else if exhausted_all {
                skipped_incomplete_count += 1;
                next_probe_offset = idx + 1;
            } else {
                next_probe_offset = idx;
                has_unhydrated_cold_line = true;
                break;
            }
        }

        if let Some(summary) = hydrated_summary {
            items.push(summary);
        } else {
            items.push(TestBranchReleaseSummary {
                slug,
                latest_tag: top.tag.clone(),
                candidate_tags,
                next_probe_offset,
                core: top.core,
                seq: top.seq,
                published_at: String::new(),
                body: String::new(),
                matched_asset: None,
                sha256_asset: None,
                detail_hydrated: false,
            });
        }
    }

    items.sort_by(|a, b| {
        b.detail_hydrated
            .cmp(&a.detail_hydrated)
            .then_with(|| b.published_at.cmp(&a.published_at))
            .then_with(|| (b.core, b.seq).cmp(&(a.core, a.seq)))
            .then_with(|| a.slug.cmp(&b.slug))
    });

    let probe_truncated = rate_limited || (has_unhydrated_cold_line && !exhausted_all);
    let truncation_reason = if rate_limited {
        Some(format!(
            "已跳过 {skipped_incomplete_count} 个未完成或缺少本平台资产的测试版，因 GitHub API 配额保护已暂停补水；冷门测试线可在选中后继续探测"
        ))
    } else if probe_truncated {
        Some(format!(
            "已扫描前 {RELEASE_SCAN_MAX_PAGES} 页发布记录并跳过 {skipped_incomplete_count} 个不完整条目；部分较早冷门测试线可在选中后按批续查"
        ))
    } else {
        None
    };

    Ok(TestReleaseListResult {
        items,
        skipped_incomplete_count,
        probe_truncated,
        next_probe_cursor: probe_truncated.then_some(0),
        truncation_reason,
    })
}

fn download_file(url: &str, dest: &Path) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = dest.with_extension("download.tmp");
    let _ = fs::remove_file(&tmp);

    let out = Command::new("curl")
        .args([
            "-fSL",
            "--connect-timeout",
            "10",
            "--max-time",
            "600",
            "-H",
            "User-Agent: Arbiter-Desktop",
            "-o",
        ])
        .arg(&tmp)
        .arg(url)
        .output()
        .context("下载更新安装包失败")?;
    if !out.status.success() {
        let _ = fs::remove_file(&tmp);
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!("下载安装包失败: {}", stderr.trim());
    }
    fs::rename(&tmp, dest)?;
    Ok(())
}

fn download_file_with_progress<F>(
    url: &str,
    dest: &Path,
    phase: &str,
    total_bytes: u64,
    on_progress: &mut F,
) -> Result<()>
where
    F: FnMut(UpdateDownloadProgress),
{
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = dest.with_extension("download.tmp");
    let _ = fs::remove_file(&tmp);

    let mut child = Command::new("curl")
        .args([
            "-f",
            "-s",
            "-S",
            "-L",
            "--connect-timeout",
            "10",
            "--max-time",
            "600",
            "-H",
            "User-Agent: Arbiter-Desktop",
            "-o",
        ])
        .arg(&tmp)
        .arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("启动下载更新安装包进程失败")?;

    let mut samples: VecDeque<(Instant, u64)> = VecDeque::new();
    loop {
        let now = Instant::now();
        let downloaded = fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
        samples.push_back((now, downloaded));
        while samples.len() > 2
            && now.duration_since(samples.front().unwrap().0) > Duration::from_millis(1200)
        {
            samples.pop_front();
        }
        let speed_bps = if let (Some(first), Some(last)) = (samples.front(), samples.back()) {
            let dt = last.0.duration_since(first.0).as_secs_f64();
            if dt > 0.05 && last.1 >= first.1 {
                ((last.1 - first.1) as f64 / dt) as u64
            } else {
                0
            }
        } else {
            0
        };
        on_progress(UpdateDownloadProgress {
            phase: phase.to_string(),
            downloaded_bytes: downloaded,
            total_bytes,
            speed_bps,
        });

        match child.try_wait().context("等待下载进程失败")? {
            Some(status) => {
                if !status.success() {
                    let mut err_buf = String::new();
                    if let Some(mut stderr) = child.stderr.take() {
                        let _ = stderr.read_to_string(&mut err_buf);
                    }
                    let _ = fs::remove_file(&tmp);
                    bail!("下载安装包失败: {}", err_buf.trim());
                }
                break;
            }
            None => thread::sleep(Duration::from_millis(100)),
        }
    }

    let final_bytes = fs::metadata(&tmp).map(|m| m.len()).unwrap_or(total_bytes);
    on_progress(UpdateDownloadProgress {
        phase: phase.to_string(),
        downloaded_bytes: final_bytes,
        total_bytes: total_bytes.max(final_bytes),
        speed_bps: 0,
    });
    fs::rename(&tmp, dest)?;
    Ok(())
}

fn extract_sha256_hex_token(line: &str) -> Option<String> {
    line.split_whitespace()
        .next()
        .map(str::to_ascii_lowercase)
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn verify_sha256(file: &Path, sha_file: &Path, asset_name: &str) -> Result<()> {
    let raw = fs::read_to_string(sha_file).context("读取 sha256 校验文件失败")?;
    let non_empty_lines: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let expected = non_empty_lines
        .iter()
        .find(|line| line.contains(asset_name))
        .and_then(|line| extract_sha256_hex_token(line))
        .or_else(|| {
            if non_empty_lines.len() == 1 {
                extract_sha256_hex_token(non_empty_lines[0])
            } else {
                None
            }
        })
        .ok_or_else(|| anyhow!("sha256 文件中未找到 {asset_name} 的有效校验值: {raw}"))?;

    #[cfg(target_os = "macos")]
    let actual = {
        let out = Command::new("shasum")
            .args(["-a", "256"])
            .arg(file)
            .output()
            .context("执行 shasum 校验命令失败")?;
        if !out.status.success() {
            bail!("sha256 计算失败");
        }
        extract_sha256_hex_token(&String::from_utf8_lossy(&out.stdout)).unwrap_or_default()
    };

    #[cfg(target_os = "windows")]
    let actual = {
        let out = Command::new("certutil")
            .arg("-hashfile")
            .arg(file)
            .arg("SHA256")
            .output()
            .context("执行 certutil 校验命令失败")?;
        if !out.status.success() {
            bail!("sha256 计算失败");
        }
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|line| {
                let t = line.trim().to_ascii_lowercase();
                (t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit())).then_some(t)
            })
            .next()
            .unwrap_or_default()
    };

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let actual = {
        let out = Command::new("sha256sum")
            .arg(file)
            .output()
            .context("执行 sha256sum 校验命令失败")?;
        if !out.status.success() {
            bail!("sha256 计算失败");
        }
        extract_sha256_hex_token(&String::from_utf8_lossy(&out.stdout)).unwrap_or_default()
    };

    if actual != expected {
        bail!("安装包 SHA256 校验不匹配: 期望 {expected}，实际 {actual}");
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn find_app_bundle_in_dir(dir: &Path, expected_bundle_name: &str, depth: usize) -> Option<PathBuf> {
    if depth > 3 {
        return None;
    }
    let direct = dir.join(expected_bundle_name);
    if let Ok(meta) = fs::symlink_metadata(&direct)
        && !meta.file_type().is_symlink()
        && meta.is_dir()
    {
        return Some(direct);
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        if p.extension().is_some_and(|e| e == "app") {
            continue;
        }
        if let Some(found) = find_app_bundle_in_dir(&p, expected_bundle_name, depth + 1) {
            return Some(found);
        }
    }
    None
}

#[cfg(target_os = "macos")]
pub fn resolve_macos_install_target() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = Some(exe.as_path());
        while let Some(p) = cur {
            if p.extension().is_some_and(|e| e == "app") {
                return p.to_path_buf();
            }
            cur = p.parent();
        }
    }
    PathBuf::from(format!(
        "/Applications/{}.app",
        arbiter_workspace::app_display_name()
    ))
}

#[cfg(target_os = "macos")]
pub fn resolve_macos_side_by_side_test_target() -> PathBuf {
    let current_app = resolve_macos_install_target();
    if let Some(parent) = current_app.parent()
        && parent.exists()
    {
        return parent.join("Arbiter Test.app");
    }
    PathBuf::from("/Applications/Arbiter Test.app")
}

#[cfg(target_os = "windows")]
fn resolve_windows_install_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("获取当前可执行文件路径失败")?;
    let exe = arbiter_workspace::strip_windows_verbatim_prefix(exe);
    let dir = exe
        .parent()
        .ok_or_else(|| anyhow!("无法确定当前 Arbiter 安装目录: {}", exe.display()))?;
    Ok(arbiter_workspace::strip_windows_verbatim_prefix(
        dir.to_path_buf(),
    ))
}

#[cfg(target_os = "windows")]
fn is_windows_dir_writable(dir: &Path) -> bool {
    if !dir.exists() {
        return false;
    }
    let probe = dir.join(format!(".arbiter-write-probe-{}", std::process::id()));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

#[cfg(target_os = "windows")]
fn default_windows_test_install_dir() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        return arbiter_workspace::strip_windows_verbatim_prefix(
            PathBuf::from(local).join("Programs").join("Arbiter Test"),
        );
    }
    if let Some(profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
        return arbiter_workspace::strip_windows_verbatim_prefix(
            PathBuf::from(profile)
                .join("AppData")
                .join("Local")
                .join("Programs")
                .join("Arbiter Test"),
        );
    }
    PathBuf::from(r"C:\Program Files\Arbiter Test")
}

/// 下载并自动安装更新；返回 `(实际安装位置或包路径, 是否已完成覆盖替换可立即重启)`
#[allow(dead_code)]
pub fn download_and_install_release<F>(
    rel: &ReleaseCheckResult,
    on_progress: F,
) -> Result<(PathBuf, bool)>
where
    F: FnMut(UpdateDownloadProgress),
{
    match download_and_install_release_with_mode(rel, InstallMode::ReplaceSelf, on_progress)? {
        InstallOutcome::ReplacedReadyToRelaunch { target_path } => Ok((target_path, true)),
        InstallOutcome::WindowsRelaunchReady { pkg_path } => Ok((pkg_path, true)),
        InstallOutcome::SideBySideInstalled { app_path } => Ok((app_path, false)),
        InstallOutcome::ManualPackageReady { pkg_path, .. } => Ok((pkg_path, false)),
    }
}

pub fn download_and_install_release_with_mode<F>(
    rel: &ReleaseCheckResult,
    mode: InstallMode,
    mut on_progress: F,
) -> Result<InstallOutcome>
where
    F: FnMut(UpdateDownloadProgress),
{
    let expected_flavor = match mode {
        InstallMode::InstallSideBySideTest => AppFlavor::Test,
        InstallMode::ReplaceSelf => current_app_flavor(),
    };

    let Some(asset) = &rel.matched_asset else {
        bail!("未找到适用于当前系统的安装包 ({})", rel.latest_tag);
    };
    if !asset_matches_flavor(&asset.name, expected_flavor) {
        bail!(
            "安装包风味不匹配 ({}): 期望 {:?}，实际 {}",
            rel.latest_tag,
            expected_flavor,
            asset.name
        );
    }

    let update_dir = arbiter_home().join("updates").join(&rel.latest_tag);
    let _ = fs::create_dir_all(&update_dir);
    let pkg_path = update_dir.join(&asset.name);

    let dl_phase = format!("正在下载 {}...", rel.latest_tag);
    download_file_with_progress(
        &asset.browser_download_url,
        &pkg_path,
        &dl_phase,
        asset.size,
        &mut on_progress,
    )?;

    let final_bytes = fs::metadata(&pkg_path)
        .map(|m| m.len())
        .unwrap_or(asset.size);
    let total_bytes = asset.size.max(final_bytes);

    if let Some(sha_asset) = &rel.sha256_asset {
        on_progress(UpdateDownloadProgress {
            phase: "正在校验安装包完整性...".to_string(),
            downloaded_bytes: final_bytes,
            total_bytes,
            speed_bps: 0,
        });
        let sha_path = update_dir.join(&sha_asset.name);
        download_file(&sha_asset.browser_download_url, &sha_path)?;
        verify_sha256(&pkg_path, &sha_path, &asset.name)?;
    }

    on_progress(UpdateDownloadProgress {
        phase: format!("正在解压并安装 {}...", rel.latest_tag),
        downloaded_bytes: final_bytes,
        total_bytes,
        speed_bps: 0,
    });

    #[cfg(target_os = "macos")]
    {
        let low = asset.name.to_ascii_lowercase();
        let (expected_bundle_name, target_app) = match mode {
            InstallMode::ReplaceSelf => (
                format!("{}.app", arbiter_workspace::app_display_name()),
                resolve_macos_install_target(),
            ),
            InstallMode::InstallSideBySideTest => (
                "Arbiter Test.app".to_string(),
                resolve_macos_side_by_side_test_target(),
            ),
        };
        let extract_dir = update_dir.join("extracted");
        let _ = fs::remove_dir_all(&extract_dir);
        fs::create_dir_all(&extract_dir)?;

        if low.ends_with(".tar.gz") || low.ends_with(".tgz") {
            let st = Command::new("tar")
                .args(["-xzf"])
                .arg(&pkg_path)
                .arg("-C")
                .arg(&extract_dir)
                .output()
                .context("解压 .tar.gz 更新包失败")?;
            if !st.status.success() {
                bail!("解压失败: {}", String::from_utf8_lossy(&st.stderr).trim());
            }
            let src_app = find_app_bundle_in_dir(&extract_dir, &expected_bundle_name, 0)
                .ok_or_else(|| anyhow!("解压包中未找到 {expected_bundle_name}"))?;
            install_macos_app_bundle(&src_app, &extract_dir, &target_app)?;
            let _ = fs::remove_dir_all(&extract_dir);
            return Ok(match mode {
                InstallMode::ReplaceSelf => InstallOutcome::ReplacedReadyToRelaunch {
                    target_path: target_app,
                },
                InstallMode::InstallSideBySideTest => InstallOutcome::SideBySideInstalled {
                    app_path: target_app,
                },
            });
        } else if low.ends_with(".zip") {
            let st = Command::new("unzip")
                .args(["-q", "-o"])
                .arg(&pkg_path)
                .arg("-d")
                .arg(&extract_dir)
                .output()
                .context("解压 .zip 更新包失败")?;
            if !st.status.success() {
                bail!("解压失败: {}", String::from_utf8_lossy(&st.stderr).trim());
            }
            let src_app = find_app_bundle_in_dir(&extract_dir, &expected_bundle_name, 0)
                .ok_or_else(|| anyhow!("解压包中未找到 {expected_bundle_name}"))?;
            install_macos_app_bundle(&src_app, &extract_dir, &target_app)?;
            let _ = fs::remove_dir_all(&extract_dir);
            return Ok(match mode {
                InstallMode::ReplaceSelf => InstallOutcome::ReplacedReadyToRelaunch {
                    target_path: target_app,
                },
                InstallMode::InstallSideBySideTest => InstallOutcome::SideBySideInstalled {
                    app_path: target_app,
                },
            });
        } else if low.ends_with(".dmg") {
            let mnt_dir = update_dir.join("mnt");
            if fs::symlink_metadata(&mnt_dir).is_ok() {
                if is_macos_mountpoint(&mnt_dir)? {
                    let _ = Command::new("hdiutil")
                        .args(["detach", "-force"])
                        .arg(&mnt_dir)
                        .output();
                    if is_macos_mountpoint(&mnt_dir)? {
                        bail!(
                            "残留 DMG 挂载点无法卸载，已中止安装以避免误删数据: {}",
                            mnt_dir.display()
                        );
                    }
                }
                let _ = fs::remove_dir_all(&mnt_dir);
            }
            fs::create_dir_all(&mnt_dir)?;
            let attach = Command::new("hdiutil")
                .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
                .arg(&mnt_dir)
                .arg(&pkg_path)
                .output()
                .context("挂载 DMG 失败")?;
            if !attach.status.success() {
                if matches!(is_macos_mountpoint(&mnt_dir), Ok(false)) {
                    let _ = fs::remove_dir_all(&mnt_dir);
                }
                bail!(
                    "挂载 DMG 失败: {}",
                    String::from_utf8_lossy(&attach.stderr).trim()
                );
            }
            let copy_res = find_app_bundle_in_dir(&mnt_dir, &expected_bundle_name, 0)
                .ok_or_else(|| anyhow!("DMG 内未找到 {expected_bundle_name}"))
                .and_then(|src_app| install_macos_app_bundle(&src_app, &mnt_dir, &target_app));
            let _ = Command::new("hdiutil")
                .args(["detach", "-force"])
                .arg(&mnt_dir)
                .output();
            match is_macos_mountpoint(&mnt_dir) {
                Ok(false) => {
                    let _ = fs::remove_dir_all(&mnt_dir);
                }
                Ok(true) => {
                    eprintln!(
                        "[arbiter-updater] 警告: 安装后 DMG 挂载点仍未卸载，已跳过删除目录: {}",
                        mnt_dir.display()
                    );
                }
                Err(e) => {
                    eprintln!(
                        "[arbiter-updater] 警告: 安装后校验 DMG 挂载状态失败，已跳过删除目录 {}: {e}",
                        mnt_dir.display()
                    );
                }
            }
            copy_res?;
            return Ok(match mode {
                InstallMode::ReplaceSelf => InstallOutcome::ReplacedReadyToRelaunch {
                    target_path: target_app,
                },
                InstallMode::InstallSideBySideTest => InstallOutcome::SideBySideInstalled {
                    app_path: target_app,
                },
            });
        }
        return Ok(InstallOutcome::ManualPackageReady {
            install_cmd: format!("open \"{}\"", pkg_path.display()),
            hint: format!("安装包已下载至 {}，请手动打开完成安装。", pkg_path.display()),
            pkg_path,
        });
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let low = asset.name.to_ascii_lowercase();
        let normalized_pkg = arbiter_workspace::strip_windows_verbatim_prefix(pkg_path);
        match mode {
            InstallMode::ReplaceSelf => {
                if (low.ends_with("-setup.exe") || low.ends_with(".zip"))
                    && let Ok(install_dir) = resolve_windows_install_dir()
                    && is_windows_dir_writable(&install_dir)
                {
                    return Ok(InstallOutcome::WindowsRelaunchReady {
                        pkg_path: normalized_pkg,
                    });
                }
                let (install_cmd, hint) = if low.ends_with(".zip") {
                    let fallback_dir = resolve_windows_install_dir()
                        .unwrap_or_else(|_| default_windows_test_install_dir());
                    (
                        format!(
                            "powershell -NoProfile -Command \"Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force\"",
                            normalized_pkg.display(),
                            fallback_dir.display()
                        ),
                        "无法写入当前安装目录，请关闭 Arbiter 后使用管理员权限或上述命令解压覆盖安装。".to_string(),
                    )
                } else {
                    (
                        format!("\"{}\"", normalized_pkg.display()),
                        "当前安装目录不可写，请退出 Arbiter 后手动运行上述安装程序完成升级。".to_string(),
                    )
                };
                return Ok(InstallOutcome::ManualPackageReady {
                    pkg_path: normalized_pkg,
                    install_cmd,
                    hint,
                });
            }
            InstallMode::InstallSideBySideTest => {
                let test_dir = default_windows_test_install_dir();
                let test_dir_clean = test_dir
                    .to_string_lossy()
                    .trim()
                    .trim_end_matches(['\\', '/'])
                    .to_string();
                if low.ends_with("-setup.exe") {
                    let status = Command::new(&normalized_pkg)
                        .raw_arg(format!("/S /D={test_dir_clean}"))
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .creation_flags(CREATE_NO_WINDOW)
                        .status()
                        .context("执行 Arbiter Test 静默安装程序失败")?;
                    if !status.success() {
                        bail!("Arbiter Test 安装程序退出码非 0: {:?}", status.code());
                    }
                    let target_exe = test_dir.join("ArbiterTest.exe");
                    if !target_exe.exists() {
                        bail!("安装完成但未找到 {}", target_exe.display());
                    }
                    return Ok(InstallOutcome::SideBySideInstalled {
                        app_path: target_exe,
                    });
                }
                let install_cmd = if low.ends_with(".zip") {
                    format!(
                        "powershell -NoProfile -Command \"Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force\"",
                        normalized_pkg.display(),
                        test_dir_clean
                    )
                } else {
                    format!("\"{}\"", normalized_pkg.display())
                };
                return Ok(InstallOutcome::ManualPackageReady {
                    pkg_path: normalized_pkg,
                    install_cmd,
                    hint: format!(
                        "仅获取到便携包，请使用上述命令解压至 {} 后启动 ArbiterTest.exe（不影响当前正式版）。",
                        test_dir_clean
                    ),
                });
            }
        }
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let low = asset.name.to_ascii_lowercase();
        let (install_cmd, hint) = if low.ends_with(".deb") {
            let extra = if mode == InstallMode::InstallSideBySideTest {
                "（独立包 arbiter-test 将安装至 /opt/arbiter-test/ 并创建 /usr/bin/arbiter-test，不覆盖正式版）"
            } else {
                ""
            };
            (
                format!("sudo dpkg -i \"{}\"", pkg_path.display()),
                format!("安装包已下载完成，请在终端执行上述命令完成安装{extra}。"),
            )
        } else {
            (
                format!("tar -xzf \"{}\"", pkg_path.display()),
                "压缩包已下载完成，请解压并替换对应可执行文件后重启。".to_string(),
            )
        };
        Ok(InstallOutcome::ManualPackageReady {
            pkg_path,
            install_cmd,
            hint,
        })
    }
}

#[cfg(target_os = "macos")]
fn ensure_bundle_inside_root(src_app: &Path, allowed_root: &Path, target_app: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(src_app)
        .with_context(|| format!("读取更新源包元数据失败: {}", src_app.display()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        bail!("更新源包必须是常规目录而非符号链接: {}", src_app.display());
    }
    let src_canon = fs::canonicalize(src_app)
        .with_context(|| format!("解析更新源包真实路径失败: {}", src_app.display()))?;
    let root_canon = fs::canonicalize(allowed_root)
        .with_context(|| format!("解析更新根目录真实路径失败: {}", allowed_root.display()))?;
    if !src_canon.starts_with(&root_canon) {
        bail!(
            "更新源包超出允许根目录范围: {} (root: {})",
            src_canon.display(),
            root_canon.display()
        );
    }
    if fs::symlink_metadata(target_app).is_ok()
        && let Ok(target_canon) = fs::canonicalize(target_app)
        && (src_canon == target_canon
            || src_canon.starts_with(&target_canon)
            || target_canon.starts_with(&src_canon))
    {
        bail!(
            "更新源包与目标应用路径非法重叠: src={}, target={}",
            src_canon.display(),
            target_canon.display()
        );
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn is_macos_mountpoint(dir: &Path) -> Result<bool> {
    match fs::symlink_metadata(dir) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => {
            return Err(e).with_context(|| format!("读取挂载目录状态失败: {}", dir.display()));
        }
    }
    let target_canon = fs::canonicalize(dir)
        .with_context(|| format!("解析挂载目录真实路径失败: {}", dir.display()))?;
    let out = Command::new("hdiutil")
        .arg("info")
        .output()
        .context("执行 hdiutil info 查询挂载状态失败")?;
    if !out.status.success() {
        bail!(
            "hdiutil info 查询失败: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    for line in stdout.lines() {
        if !line.trim_start().starts_with("/dev/") {
            continue;
        }
        let Some(last_field) = line
            .split('\t')
            .rev()
            .map(|s| s.trim_end_matches('\r'))
            .find(|s| !s.trim().is_empty())
        else {
            continue;
        };
        if last_field.starts_with('/')
            && let Ok(mp_canon) = fs::canonicalize(last_field)
            && mp_canon == target_canon
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(target_os = "macos")]
fn install_macos_app_bundle(src_app: &Path, allowed_root: &Path, target_app: &Path) -> Result<()> {
    ensure_bundle_inside_root(src_app, allowed_root, target_app)?;
    let stage_backup = target_app.with_extension("app.old");
    let _ = fs::remove_dir_all(&stage_backup);
    if target_app.exists() {
        fs::rename(target_app, &stage_backup)
            .with_context(|| format!("备份旧版应用失败: {}", target_app.display()))?;
    }

    let copy = Command::new("ditto")
        .arg(src_app)
        .arg(target_app)
        .output()
        .context("执行 ditto 替换应用失败")?;
    if !copy.status.success() {
        let _ = fs::remove_dir_all(target_app);
        if stage_backup.exists() {
            let _ = fs::rename(&stage_backup, target_app);
        }
        bail!(
            "ditto 复制新版失败: {}",
            String::from_utf8_lossy(&copy.stderr).trim()
        );
    }
    let _ = fs::remove_dir_all(&stage_backup);
    let _ = Command::new("xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(target_app)
        .output();
    let _ = Command::new("touch").arg(target_app).output();
    Ok(())
}

#[cfg(target_os = "windows")]
const WINDOWS_RELAUNCH_SCRIPT: &str = r#"param(
    [Parameter(Mandatory = $true)][int]$OldPid,
    [Parameter(Mandatory = $true)][string]$PkgPath,
    [Parameter(Mandatory = $true)][string]$InstallDir,
    [Parameter(Mandatory = $true)][string]$LogPath,
    [Parameter(Mandatory = $true)][string]$TargetExeName
)

$ErrorActionPreference = "Stop"

function Write-Log([string]$Message) {
    $ts = (Get-Date).ToString("yyyy-MM-dd HH:mm:ss.fff")
    $line = "[$ts] $Message"
    try {
        $parent = Split-Path -Parent $LogPath
        if ($parent -and -not (Test-Path -LiteralPath $parent)) {
            New-Item -ItemType Directory -Path $parent -Force | Out-Null
        }
        Add-Content -LiteralPath $LogPath -Value $line -Encoding UTF8
    } catch {}
}

function Show-FatalAlert([string]$Message) {
    Write-Log "FATAL: $Message"
    try {
        Add-Type -AssemblyName System.Windows.Forms -ErrorAction Stop
        [System.Windows.Forms.MessageBox]::Show(
            $Message,
            "Arbiter 更新失败",
            [System.Windows.Forms.MessageBoxButtons]::OK,
            [System.Windows.Forms.MessageBoxIcon]::Error
        ) | Out-Null
    } catch {
        try {
            $shell = New-Object -ComObject WScript.Shell
            $shell.Popup($Message, 0, "Arbiter 更新失败", 16) | Out-Null
        } catch {}
    }
}

function Test-PidAlive([int]$TargetPid) {
    $proc = $null
    try {
        $proc = [System.Diagnostics.Process]::GetProcessById($TargetPid)
        return (-not $proc.HasExited)
    } catch {
        return $false
    } finally {
        if ($null -ne $proc) {
            $proc.Dispose()
        }
    }
}

function Copy-FileWithRetry([string]$Src, [string]$Dst, [int]$MaxRetries = 5) {
    for ($r = 1; $r -le $MaxRetries; $r++) {
        try {
            Copy-Item -LiteralPath $Src -Destination $Dst -Force
            return
        } catch {
            if ($r -ge $MaxRetries) {
                throw "复制文件失败 ($Src -> $Dst): $($_.Exception.Message)"
            }
            Start-Sleep -Milliseconds 300
        }
    }
}

function Restore-BackupFiles([string]$BackupDir, [string]$DestDir, [string[]]$Files) {
    if (-not (Test-Path -LiteralPath $BackupDir)) {
        return $false
    }
    try {
        foreach ($name in $Files) {
            $bakFile = Join-Path $BackupDir $name
            if (Test-Path -LiteralPath $bakFile) {
                $dstFile = Join-Path $DestDir $name
                Copy-FileWithRetry -Src $bakFile -Dst $dstFile -MaxRetries 5
            }
        }
        return $true
    } catch {
        Write-Log "错误: 还原备份失败: $($_.Exception.Message)"
        return $false
    }
}

function Test-FilesMatchBackup([string]$BackupDir, [string]$DestDir, [string[]]$CoreFiles) {
    foreach ($name in $CoreFiles) {
        $bakFile = Join-Path $BackupDir $name
        if (-not (Test-Path -LiteralPath $bakFile)) {
            continue
        }
        $dstFile = Join-Path $DestDir $name
        if (-not (Test-Path -LiteralPath $dstFile)) {
            Write-Log "校验失败: 还原后缺失 $dstFile"
            return $false
        }
        $bakHash = (Get-FileHash -LiteralPath $bakFile -Algorithm SHA256).Hash
        $dstHash = (Get-FileHash -LiteralPath $dstFile -Algorithm SHA256).Hash
        if ($bakHash -ne $dstHash) {
            Write-Log "校验失败: $dstFile 哈希与备份不一致 ($dstHash != $bakHash)"
            return $false
        }
    }
    return $true
}

$cleanDir = $InstallDir.Trim().Trim('"').TrimEnd('\', '/')
$launchWorkDir = if ($cleanDir -match '^[A-Za-z]:$') { "$cleanDir\" } else { $cleanDir }
$coreBins = @($TargetExeName, "arbiter-ctl.exe", "arbiter-pty-host.exe")
$backupDir = Join-Path $env:TEMP ("arbiter-update-backup-" + $PID)

Write-Log "开始执行 Arbiter Windows 事务性更新重启: OldPid=$OldPid, TargetExe=$TargetExeName, PkgPath=$PkgPath, InstallDir=$cleanDir"

# 1. 循环等待旧进程退出（最多 150 次 x 200ms = 30s）
$waitExited = $false
for ($i = 0; $i -lt 150; $i++) {
    if (-not (Test-PidAlive -TargetPid $OldPid)) {
        $waitExited = $true
        Write-Log "旧进程 (PID=$OldPid) 已退出 (等待约 $($i * 200)ms)"
        break
    }
    Start-Sleep -Milliseconds 200
}

$installed = $false
$rollbackClean = $true
$lastErr = ""
$backedUpFiles = @()
$preHashes = @{}
$preTimes = @{}

if (-not $waitExited) {
    $lastErr = "等待旧进程 (PID=$OldPid) 退出超时 (30s)"
    Write-Log "错误: $lastErr"
} else {
    # 2. 写入任何文件前先完整备份全部核心二进制及图标
    try {
        if (Test-Path -LiteralPath $backupDir) {
            Remove-Item -LiteralPath $backupDir -Recurse -Force
        }
        New-Item -ItemType Directory -Path $backupDir -Force | Out-Null

        $candidatesToBackup = @($coreBins)
        Get-ChildItem -LiteralPath $launchWorkDir -Filter "*.ico" -File -ErrorAction SilentlyContinue | ForEach-Object {
            $candidatesToBackup += $_.Name
        }

        foreach ($name in ($candidatesToBackup | Select-Object -Unique)) {
            $srcFile = Join-Path $launchWorkDir $name
            if (Test-Path -LiteralPath $srcFile) {
                $dstBak = Join-Path $backupDir $name
                Copy-FileWithRetry -Src $srcFile -Dst $dstBak -MaxRetries 5
                $backedUpFiles += $name
                if ($coreBins -contains $name) {
                    $preHashes[$name] = (Get-FileHash -LiteralPath $srcFile -Algorithm SHA256).Hash
                    $preTimes[$name] = (Get-Item -LiteralPath $srcFile).LastWriteTimeUtc.Ticks
                }
            }
        }
        Write-Log "已完成更新前快照备份 ($($backedUpFiles -join ', ')) -> $backupDir"
    } catch {
        $lastErr = "更新前创建完整备份失败: $($_.Exception.Message)"
        Write-Log "错误: $lastErr"
        $backedUpFiles = @()
    }

    if ($lastErr -eq "") {
        $pkgLower = $PkgPath.ToLowerInvariant()
        $pkgDir = Split-Path -Parent $PkgPath

        # 3. 最多 5 次事务性覆写重试（失败即刻整套还原旧版 3 二进制）
        for ($attempt = 1; $attempt -le 5; $attempt++) {
            $stagingDir = $null
            $installerProc = $null
            try {
                if ($pkgLower.EndsWith("-setup.exe")) {
                    $psi = New-Object System.Diagnostics.ProcessStartInfo
                    $psi.FileName = $PkgPath
                    # NSIS 规范: /D= 必须为最后一个参数，严禁加双引号且必须去除尾部反斜杠
                    $psi.Arguments = "/S /D=$cleanDir"
                    $psi.UseShellExecute = $false
                    $psi.CreateNoWindow = $true
                    Write-Log "第 $attempt 次执行 NSIS 静默安装: $PkgPath $($psi.Arguments)"
                    $installerProc = [System.Diagnostics.Process]::Start($psi)
                    if ($null -eq $installerProc) {
                        throw "无法启动安装进程: $PkgPath"
                    }
                    $installerProc.WaitForExit()
                    $exitCode = $installerProc.ExitCode
                    if ($exitCode -ne 0) {
                        throw "NSIS 安装进程退出码非 0: $exitCode"
                    }

                    $changedAny = $false
                    $unchangedPreExisting = $false
                    foreach ($binName in $coreBins) {
                        $dstBin = Join-Path $launchWorkDir $binName
                        if (-not (Test-Path -LiteralPath $dstBin)) {
                            throw "NSIS 安装后缺少核心二进制: $binName"
                        }
                        $item = Get-Item -LiteralPath $dstBin
                        if ($item.Length -le 0) {
                            throw "NSIS 安装后核心二进制为空文件: $binName"
                        }
                        if ($preHashes.ContainsKey($binName)) {
                            $curHash = (Get-FileHash -LiteralPath $dstBin -Algorithm SHA256).Hash
                            $curTime = $item.LastWriteTimeUtc.Ticks
                            if ($curHash -ne $preHashes[$binName] -or $curTime -ne $preTimes[$binName]) {
                                $changedAny = $true
                            } else {
                                $unchangedPreExisting = $true
                            }
                        }
                    }
                    if ($changedAny -and $unchangedPreExisting) {
                        throw "检测到 NSIS 仅部分刷新了核心二进制（可能被外部进程占用）"
                    }
                } elseif ($pkgLower.EndsWith(".zip")) {
                    $stagingDir = Join-Path $pkgDir ("staging-" + [Guid]::NewGuid().ToString("N"))
                    New-Item -ItemType Directory -Path $stagingDir -Force | Out-Null
                    Write-Log "第 $attempt 次解压更新包到暂存目录: $stagingDir"
                    Expand-Archive -LiteralPath $PkgPath -DestinationPath $stagingDir -Force

                    $rootExe = Join-Path $stagingDir $TargetExeName
                    if (Test-Path -LiteralPath $rootExe) {
                        $payloadRoot = $stagingDir
                    } else {
                        $foundExe = Get-ChildItem -Path $stagingDir -Filter $TargetExeName -File -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
                        if ($null -eq $foundExe) {
                            throw "压缩包中未包含 $TargetExeName"
                        }
                        $payloadRoot = $foundExe.DirectoryName
                    }

                    foreach ($binName in $coreBins) {
                        $srcBin = Join-Path $payloadRoot $binName
                        if (-not (Test-Path -LiteralPath $srcBin)) {
                            throw "压缩包中缺少核心二进制: $binName"
                        }
                        if ((Get-Item -LiteralPath $srcBin).Length -le 0) {
                            throw "压缩包中核心二进制为空文件: $binName"
                        }
                    }

                    if (-not (Test-Path -LiteralPath $launchWorkDir)) {
                        New-Item -ItemType Directory -Path $launchWorkDir -Force | Out-Null
                    }

                    Write-Log "正在逐个覆写核心三件套与资源: $payloadRoot -> $launchWorkDir"
                    foreach ($binName in $coreBins) {
                        $srcBin = Join-Path $payloadRoot $binName
                        $dstBin = Join-Path $launchWorkDir $binName
                        Copy-FileWithRetry -Src $srcBin -Dst $dstBin -MaxRetries 5
                    }
                    Get-ChildItem -LiteralPath $payloadRoot -File | Where-Object { $coreBins -notcontains $_.Name } | ForEach-Object {
                        $dstExtra = Join-Path $launchWorkDir $_.Name
                        Copy-FileWithRetry -Src $_.FullName -Dst $dstExtra -MaxRetries 5
                    }
                } else {
                    throw "不支持的更新包类型: $PkgPath"
                }

                $installed = $true
                Write-Log "第 $attempt 次事务性更新安装成功"
                break
            } catch {
                $lastErr = $_.Exception.Message
                Write-Log "第 $attempt 次更新安装失败: $lastErr"
                if ($backedUpFiles.Count -gt 0) {
                    Write-Log "正在整套还原备份的旧版文件..."
                    $restoredOk = Restore-BackupFiles -BackupDir $backupDir -DestDir $launchWorkDir -Files $backedUpFiles
                    $verifiedOk = $restoredOk -and (Test-FilesMatchBackup -BackupDir $backupDir -DestDir $launchWorkDir -CoreFiles $coreBins)
                    $rollbackClean = $verifiedOk
                    if ($verifiedOk) {
                        Write-Log "已整套还原并校验全部旧版核心二进制完整"
                    } else {
                        Write-Log "错误: 整套还原或一致性校验失败，目录可能处于不完整状态"
                    }
                }
                if ($attempt -lt 5) {
                    Start-Sleep -Milliseconds 500
                }
            } finally {
                if ($null -ne $installerProc) {
                    $installerProc.Dispose()
                }
                if ($stagingDir -and (Test-Path -LiteralPath $stagingDir)) {
                    Remove-Item -LiteralPath $stagingDir -Recurse -Force -ErrorAction SilentlyContinue
                }
            }
        }
    }
}

# 清理运行态 ARBITER_* 环境变量；仅保留非对端默认目录的合法自定义 ARBITER_HOME
foreach ($varName in @(
    "ARBITER_IPC_ENDPOINT",
    "ARBITER_IPC_TOKEN",
    "ARBITER_CTL",
    "ARBITER_WORKSPACE_ID",
    "ARBITER_AGENT_NAME",
    "ARBITER_AGENT",
    "ARBITER_ROLE",
    "ARBITER_ROOT_PROJECT_DIR",
    "ARBITER_WORKTREE_REPOS",
    "ARBITER_SPEC_ROOT",
    "ARBITER_SPEC_CHANGE"
)) {
    [Environment]::SetEnvironmentVariable($varName, $null, "Process")
}
if (-not [string]::IsNullOrWhiteSpace($env:ARBITER_HOME)) {
    $oppAppDataDir = if ($TargetExeName -ieq "ArbiterTest.exe") { "arbiter" } else { "arbiter-test" }
    $oppDotDir = if ($TargetExeName -ieq "ArbiterTest.exe") { ".arbiter" } else { ".arbiter-test" }
    $oppDefault = if (-not [string]::IsNullOrWhiteSpace($env:APPDATA)) {
        Join-Path $env:APPDATA $oppAppDataDir
    } elseif (-not [string]::IsNullOrWhiteSpace($env:USERPROFILE)) {
        Join-Path $env:USERPROFILE $oppDotDir
    } else {
        $null
    }
    if ($oppDefault) {
        try {
            $rawHome = $env:ARBITER_HOME
            $curNorm = [System.IO.Path]::GetFullPath($rawHome).TrimEnd('\', '/')
            $oppNorm = [System.IO.Path]::GetFullPath($oppDefault).TrimEnd('\', '/')
            if ($curNorm -ieq $oppNorm) {
                [Environment]::SetEnvironmentVariable("ARBITER_HOME", $null, "Process")
                Write-Log "检测到对端默认目录 ARBITER_HOME ($rawHome)，已在重启前清理"
            }
        } catch {}
    }
}

# 4. 仅在整套更新成功或已验证整套还原完整时拉起对应 $TargetExeName；禁止混杂状态拉起
$targetExe = Join-Path $launchWorkDir $TargetExeName
if ($installed) {
    Write-Log "更新安装已完成，准备拉起新版程序: $targetExe"
    if (Test-Path -LiteralPath $targetExe) {
        try {
            Start-Process -FilePath $targetExe -WorkingDirectory $launchWorkDir
            Write-Log "已拉起新版程序: $targetExe"
        } catch {
            Show-FatalAlert "新版程序已安装但自动启动失败，请手动打开 $targetExe ($($_.Exception.Message))"
        }
    } else {
        Show-FatalAlert "更新完成后未找到目标可执行文件: $targetExe，请重新安装。"
    }
    if (Test-Path -LiteralPath $backupDir) {
        Remove-Item -LiteralPath $backupDir -Recurse -Force -ErrorAction SilentlyContinue
    }
} elseif ($rollbackClean -and (Test-Path -LiteralPath $targetExe)) {
    Write-Log "更新安装失败（$lastErr），已验证旧版三二进制完整还原，回退拉起原程序: $targetExe"
    try {
        Start-Process -FilePath $targetExe -WorkingDirectory $launchWorkDir
        Write-Log "已回退拉起旧版程序: $targetExe"
    } catch {
        Show-FatalAlert "更新失败且回退启动旧版程序失败，请手动重启或重新安装。原因: $lastErr"
    }
    if (Test-Path -LiteralPath $backupDir) {
        Remove-Item -LiteralPath $backupDir -Recurse -Force -ErrorAction SilentlyContinue
    }
} else {
    Show-FatalAlert "更新失败且未能完整还原旧版程序，为防止组件版本混杂已阻止启动。请保留日志 $LogPath 并重新下载安装包覆盖安装。原因: $lastErr"
}
"#;

#[cfg(any(target_os = "macos", target_os = "windows"))]
const RUNTIME_ARBITER_ENV_VARS: &[&str] = &[
    "ARBITER_IPC_ENDPOINT",
    "ARBITER_IPC_TOKEN",
    "ARBITER_CTL",
    "ARBITER_WORKSPACE_ID",
    "ARBITER_AGENT_NAME",
    "ARBITER_AGENT",
    "ARBITER_ROLE",
    "ARBITER_ROOT_PROJECT_DIR",
    "ARBITER_WORKTREE_REPOS",
    "ARBITER_SPEC_ROOT",
    "ARBITER_SPEC_CHANGE",
];

/// 跨风味旁路拉起时剥离全部 `ARBITER_*` 环境变量（含 `ARBITER_HOME`）
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn strip_all_arbiter_env(cmd: &mut Command) {
    for (k, _) in std::env::vars_os() {
        let name = k.to_string_lossy();
        let is_arbiter = if cfg!(windows) {
            name.as_bytes()
                .get(..8)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"ARBITER_"))
        } else {
            name.starts_with("ARBITER_")
        };
        if is_arbiter {
            cmd.env_remove(k);
        }
    }
}

/// 同风味自更新重启时仅剥离运行态 `ARBITER_*` 环境变量，保留合法非对端自定义 `ARBITER_HOME`
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn strip_runtime_arbiter_env(cmd: &mut Command) {
    for key in RUNTIME_ARBITER_ENV_VARS {
        cmd.env_remove(key);
    }
    if arbiter_workspace::sanitize_custom_arbiter_home_env().is_none() {
        cmd.env_remove("ARBITER_HOME");
    }
}

pub fn launch_installed_app(app_path: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("open");
        cmd.args(["-n"]).arg(app_path);
        strip_all_arbiter_env(&mut cmd);
        cmd.spawn()
            .with_context(|| format!("启动应用失败: {}", app_path.display()))?;
        return Ok(());
    }
    #[cfg(target_os = "windows")]
    {
        let normalized = arbiter_workspace::strip_windows_verbatim_prefix(app_path.to_path_buf());
        let mut cmd = Command::new(&normalized);
        if let Some(parent) = normalized.parent() {
            cmd.current_dir(parent);
        }
        strip_all_arbiter_env(&mut cmd);
        cmd.spawn()
            .with_context(|| format!("启动应用失败: {}", normalized.display()))?;
        return Ok(());
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let _ = app_path;
        Ok(())
    }
}

pub fn relaunch_app(app_or_pkg: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 0.6 && open -n \"$1\"", "arbiter-relaunch"])
            .arg(app_or_pkg);
        strip_runtime_arbiter_env(&mut cmd);
        cmd.spawn()
            .with_context(|| format!("拉起新版 {} 失败", arbiter_workspace::app_display_name()))?;
        return Ok(());
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let pkg_path = arbiter_workspace::strip_windows_verbatim_prefix(app_or_pkg.to_path_buf());
        if !pkg_path.exists() {
            bail!("更新安装包不存在: {}", pkg_path.display());
        }
        let pkg_name_low = pkg_path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if !pkg_name_low.ends_with("-setup.exe") && !pkg_name_low.ends_with(".zip") {
            bail!("不支持的 Windows 安装包格式: {}", pkg_path.display());
        }

        let install_dir = resolve_windows_install_dir()?;
        let install_dir_clean = install_dir
            .to_string_lossy()
            .trim()
            .trim_end_matches(['\\', '/'])
            .to_string();
        if install_dir_clean.is_empty() {
            bail!("无法确定有效的 Windows 安装目录");
        }

        let target_exe_name = match current_app_flavor() {
            AppFlavor::Standard => "Arbiter.exe",
            AppFlavor::Test => "ArbiterTest.exe",
        };

        let updates_dir =
            arbiter_workspace::strip_windows_verbatim_prefix(arbiter_home().join("updates"));
        fs::create_dir_all(&updates_dir)
            .with_context(|| format!("创建更新脚本目录失败: {}", updates_dir.display()))?;
        let script_path = updates_dir.join("relaunch-update.ps1");
        let log_path = updates_dir.join("relaunch.log");

        // 写入 UTF-8 BOM 以兼容 Windows PowerShell 5.1 默认编码解析中文日志与注释
        let mut script_bytes = Vec::with_capacity(3 + WINDOWS_RELAUNCH_SCRIPT.len());
        script_bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        script_bytes.extend_from_slice(WINDOWS_RELAUNCH_SCRIPT.as_bytes());
        fs::write(&script_path, script_bytes)
            .with_context(|| format!("写入更新重启脚本失败: {}", script_path.display()))?;

        let old_pid = std::process::id().to_string();
        let mut cmd = Command::new("powershell.exe");
        cmd.args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(&script_path)
            .arg(&old_pid)
            .arg(&pkg_path)
            .arg(&install_dir_clean)
            .arg(&log_path)
            .arg(target_exe_name)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        strip_runtime_arbiter_env(&mut cmd);
        cmd.spawn()
            .context("启动 Windows 静默更新重启脚本失败")?;
        return Ok(());
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let _ = app_or_pkg;
        Ok(())
    }
}
