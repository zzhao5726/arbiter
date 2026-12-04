use std::collections::VecDeque;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
pub use arbiter_workspace::CURRENT_VERSION;
use arbiter_workspace::arbiter_home;
use serde::{Deserialize, Serialize};

pub const DEFAULT_GITHUB_REPO: &str = "zzhao5726/arbiter";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReleaseChannel {
    #[default]
    Stable,
    Beta,
}

impl ReleaseChannel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stable => "正式版",
            Self::Beta => "测试版",
        }
    }
}

pub fn is_beta_version(ver: &str) -> bool {
    ver.trim().contains("-beta.")
}

pub fn current_actual_channel() -> ReleaseChannel {
    if is_beta_version(CURRENT_VERSION) {
        ReleaseChannel::Beta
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
}

impl Default for UpdaterConfig {
    fn default() -> Self {
        Self {
            auto_check: true,
            auto_download: false,
            dismissed_tag: None,
            channel: ReleaseChannel::Stable,
        }
    }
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
    pub html_url: String,
    pub published_at: String,
    pub body: String,
    pub matched_asset: Option<ReleaseAssetInfo>,
    pub sha256_asset: Option<ReleaseAssetInfo>,
    pub empty_repo_hint: Option<String>,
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
    html_url: String,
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

fn updater_config_path() -> PathBuf {
    arbiter_home().join("updater.json")
}

pub fn load_updater_config() -> UpdaterConfig {
    let path = updater_config_path();
    let Ok(raw) = fs::read_to_string(path) else {
        return UpdaterConfig::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_updater_config(cfg: &UpdaterConfig) -> Result<()> {
    let path = updater_config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, serde_json::to_string_pretty(cfg)?)?;
    Ok(())
}

fn parse_release_tag(tag: &str) -> Option<(u64, u64, u64, Option<u64>)> {
    let trimmed = tag.trim().trim_start_matches(['v', 'V']);
    let (core, beta) = match trimmed.split_once("-beta.") {
        Some((c, b)) => {
            if b.is_empty() || !b.bytes().all(|ch| ch.is_ascii_digit()) {
                return None;
            }
            (c, Some(b.parse::<u64>().ok()?))
        }
        None => {
            if trimmed.contains('-') {
                return None;
            }
            (trimmed, None)
        }
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch, beta))
}

fn github_api_get(url: &str) -> Result<(u16, String)> {
    let out = Command::new("curl")
        .args([
            "-sS",
            "-L",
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
    let Some((body, code_str)) = text.rsplit_once('\n') else {
        bail!("无法解析 GitHub HTTP 响应状态码");
    };
    let code: u16 = code_str.trim().parse().unwrap_or(0);
    Ok((code, body.to_string()))
}

fn pick_platform_asset(assets: &[GithubAssetRaw]) -> Option<ReleaseAssetInfo> {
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
            "windows-x86_64.zip",
            "-setup.exe",
            ".exe",
        ],
        _ => vec![".tar.gz", ".zip"],
    };

    for pat in priorities {
        if let Some(found) = assets.iter().find(|a| {
            let low = a.name.to_ascii_lowercase();
            !low.ends_with(".sha256") && low.contains(pat)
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

fn fetch_releases_list(repo: &str) -> Result<Vec<GithubReleaseRaw>> {
    let list_url = format!("https://api.github.com/repos/{repo}/releases?per_page=100");
    let (list_code, list_body) = github_api_get(&list_url)?;
    if list_code == 200 {
        serde_json::from_str(&list_body).context("解析 GitHub releases 列表失败")
    } else if list_code == 404 {
        bail!("仓库不存在或无法访问 (HTTP 404)");
    } else {
        bail!("GitHub API 返回 HTTP {list_code}: {list_body}");
    }
}

fn pick_highest_stable(items: Vec<GithubReleaseRaw>) -> Option<GithubReleaseRaw> {
    items
        .into_iter()
        .filter_map(|r| {
            if r.draft || r.prerelease {
                return None;
            }
            let (maj, min, pat, beta) = parse_release_tag(&r.tag_name)?;
            if beta.is_some() {
                return None;
            }
            Some(((maj, min, pat), r))
        })
        .max_by_key(|(ver, _)| *ver)
        .map(|(_, r)| r)
}

fn pick_target_release(
    repo: &str,
    channel: ReleaseChannel,
) -> Result<(Option<GithubReleaseRaw>, Option<String>)> {
    match channel {
        ReleaseChannel::Stable => {
            let latest_url = format!("https://api.github.com/repos/{repo}/releases/latest");
            let (code, body) = github_api_get(&latest_url)?;
            if code == 200 {
                let rel: GithubReleaseRaw =
                    serde_json::from_str(&body).context("解析 GitHub latest release JSON 失败")?;
                if !rel.draft
                    && !rel.prerelease
                    && matches!(parse_release_tag(&rel.tag_name), Some((_, _, _, None)))
                {
                    return Ok((Some(rel), None));
                }
            } else if code != 404 {
                bail!("GitHub API 返回 HTTP {code}: {body}");
            }
            let items = fetch_releases_list(repo)?;
            match pick_highest_stable(items) {
                Some(rel) => Ok((Some(rel), None)),
                None => Ok((None, Some("暂无正式版安装包".to_string()))),
            }
        }
        ReleaseChannel::Beta => {
            let items: Vec<GithubReleaseRaw> = fetch_releases_list(repo)?
                .into_iter()
                .filter(|r| !r.draft)
                .collect();

            let latest_stable_core = items
                .iter()
                .filter_map(|r| {
                    if r.prerelease {
                        return None;
                    }
                    let (maj, min, pat, beta) = parse_release_tag(&r.tag_name)?;
                    beta.is_none().then_some((maj, min, pat))
                })
                .max();

            if let Some(core) = latest_stable_core {
                let best_beta = items
                    .into_iter()
                    .filter_map(|r| {
                        if !r.prerelease {
                            return None;
                        }
                        let (maj, min, pat, beta) = parse_release_tag(&r.tag_name)?;
                        let beta_num = beta?;
                        ((maj, min, pat) == core).then_some((beta_num, r))
                    })
                    .max_by_key(|(n, _)| *n)
                    .map(|(_, r)| r);
                match best_beta {
                    Some(rel) => Ok((Some(rel), None)),
                    None => Ok((
                        None,
                        Some(format!(
                            "当前正式版 v{}.{}.{} 暂无测试版",
                            core.0, core.1, core.2
                        )),
                    )),
                }
            } else {
                let best_beta = items
                    .into_iter()
                    .filter_map(|r| {
                        if !r.prerelease {
                            return None;
                        }
                        let (maj, min, pat, beta) = parse_release_tag(&r.tag_name)?;
                        let beta_num = beta?;
                        Some(((maj, min, pat, beta_num), r))
                    })
                    .max_by_key(|(ver, _)| *ver)
                    .map(|(_, r)| r);
                match best_beta {
                    Some(rel) => Ok((Some(rel), None)),
                    None => Ok((None, Some("暂无测试版安装包".to_string()))),
                }
            }
        }
    }
}

fn check_ancestry_update_gate(repo: &str, target_tag: &str) -> (bool, Option<String>) {
    let current_clean = CURRENT_VERSION.trim().trim_start_matches(['v', 'V']);
    let current_tag = format!("v{current_clean}");
    if target_tag == current_tag {
        return (false, None);
    }

    let compare_url = format!("https://api.github.com/repos/{repo}/compare/{current_tag}...{target_tag}");
    match github_api_get(&compare_url) {
        Ok((200, body)) => match serde_json::from_str::<GithubCompareRaw>(&body) {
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
        Ok((code, _)) => (
            false,
            Some(format!(
                "校验代码包含关系失败（HTTP {code}，{current_tag}...{target_tag}），已保守阻止切换"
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

pub fn check_latest_release(channel: ReleaseChannel) -> Result<ReleaseCheckResult> {
    let repo = DEFAULT_GITHUB_REPO;
    let (raw_release, empty_hint) = pick_target_release(repo, channel)?;

    let Some(rel) = raw_release else {
        return Ok(ReleaseCheckResult {
            channel,
            current_version: CURRENT_VERSION.to_string(),
            latest_tag: format!("v{CURRENT_VERSION}"),
            is_prerelease: channel == ReleaseChannel::Beta,
            has_update: false,
            blocked_reason: None,
            html_url: format!("https://github.com/{repo}/releases"),
            published_at: String::new(),
            body: String::new(),
            matched_asset: None,
            sha256_asset: None,
            empty_repo_hint: empty_hint.or_else(|| Some("暂无可用安装包".to_string())),
        });
    };

    let matched_asset = pick_platform_asset(&rel.assets);
    let sha256_asset = matched_asset.as_ref().and_then(|m| {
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
    });

    let (has_update, blocked_reason) = check_ancestry_update_gate(repo, &rel.tag_name);

    Ok(ReleaseCheckResult {
        channel,
        current_version: CURRENT_VERSION.to_string(),
        latest_tag: rel.tag_name,
        is_prerelease: rel.prerelease,
        has_update,
        blocked_reason,
        html_url: rel.html_url,
        published_at: rel.published_at,
        body: rel.body,
        matched_asset,
        sha256_asset,
        empty_repo_hint: None,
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
fn find_app_bundle_in_dir(dir: &Path, depth: usize) -> Option<PathBuf> {
    if depth > 3 {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if p.extension().is_some_and(|e| e == "app") {
                return Some(p);
            }
            if let Some(found) = find_app_bundle_in_dir(&p, depth + 1) {
                return Some(found);
            }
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
    PathBuf::from("/Applications/Arbiter.app")
}

/// 下载并自动安装更新；返回 `(实际安装位置或包路径, 是否已完成覆盖替换可立即重启)`
pub fn download_and_install_release<F>(
    rel: &ReleaseCheckResult,
    mut on_progress: F,
) -> Result<(PathBuf, bool)>
where
    F: FnMut(UpdateDownloadProgress),
{
    let Some(asset) = &rel.matched_asset else {
        bail!("未找到适用于当前系统的安装包 ({})", rel.latest_tag);
    };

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
        let target_app = resolve_macos_install_target();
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
            let src_app = find_app_bundle_in_dir(&extract_dir, 0)
                .ok_or_else(|| anyhow!("解压包中未找到 Arbiter.app"))?;
            install_macos_app_bundle(&src_app, &target_app)?;
            let _ = fs::remove_dir_all(&extract_dir);
            return Ok((target_app, true));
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
            let src_app = find_app_bundle_in_dir(&extract_dir, 0)
                .ok_or_else(|| anyhow!("解压包中未找到 Arbiter.app"))?;
            install_macos_app_bundle(&src_app, &target_app)?;
            let _ = fs::remove_dir_all(&extract_dir);
            return Ok((target_app, true));
        } else if low.ends_with(".dmg") {
            let mnt_dir = update_dir.join("mnt");
            let _ = fs::create_dir_all(&mnt_dir);
            let attach = Command::new("hdiutil")
                .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
                .arg(&mnt_dir)
                .arg(&pkg_path)
                .output()
                .context("挂载 DMG 失败")?;
            if !attach.status.success() {
                bail!(
                    "挂载 DMG 失败: {}",
                    String::from_utf8_lossy(&attach.stderr).trim()
                );
            }
            let copy_res = find_app_bundle_in_dir(&mnt_dir, 0)
                .ok_or_else(|| anyhow!("DMG 内未找到 Arbiter.app"))
                .and_then(|src_app| install_macos_app_bundle(&src_app, &target_app));
            let _ = Command::new("hdiutil")
                .args(["detach", "-force"])
                .arg(&mnt_dir)
                .output();
            copy_res?;
            return Ok((target_app, true));
        }
    }

    Ok((pkg_path, false))
}

#[cfg(target_os = "macos")]
fn install_macos_app_bundle(src_app: &Path, target_app: &Path) -> Result<()> {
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
    let _ = Command::new("xattr").args(["-cr"]).arg(target_app).output();
    let _ = Command::new("touch").arg(target_app).output();
    Ok(())
}

pub fn relaunch_app(app_or_pkg: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        Command::new("sh")
            .args(["-c", "sleep 0.6 && open -n \"$1\"", "arbiter-relaunch"])
            .arg(app_or_pkg)
            .spawn()
            .context("拉起新版 Arbiter 失败")?;
        return Ok(());
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app_or_pkg;
        Ok(())
    }
}
