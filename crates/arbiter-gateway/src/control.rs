use std::io::{BufRead, BufReader, Read};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::path::Path;
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use reqwest::StatusCode;
use reqwest::blocking::{Client, RequestBuilder, Response};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::fs::{is_not_found, read_private};
use crate::{
    Health, INSPECTOR_EVENTS_PATH, PROTOCOL_VERSION, RuntimeMetadata, SecretToken, read_admin_token,
};

const PROBE_TIMEOUT: Duration = Duration::from_millis(500);
const RESPONSE_LIMIT: u64 = 32 * 1024;
static PROCESS_QUERY: LazyLock<Result<Mutex<System>, sysinfo::Error>> =
    LazyLock::new(|| System::new().map(Mutex::new));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayProbeOutcome {
    GatewayAlive,
    GatewayUnverifiedTransient,
    GatewayConfirmedDead,
}

pub struct GatewayControl {
    metadata: RuntimeMetadata,
    admin: SecretToken,
}

impl GatewayControl {
    pub fn start_local(home: &Path) -> Result<Self> {
        if let Some(control) = Self::attach(home)? {
            return Ok(control);
        }
        let binary = home.join("bin").join(if cfg!(windows) {
            "arbiter-ctl.exe"
        } else {
            "arbiter-ctl"
        });
        let flavor = if arbiter_workspace::is_test_flavor() {
            "test"
        } else {
            "standard"
        };
        let process = std::process::Command::new(binary)
            .args(["gateway", "serve", "--daemon", "--home"])
            .arg(home)
            .args(["--flavor", flavor])
            .output()
            .context("启动独立网关宿主失败")?;
        ensure!(
            process.status.success(),
            "网关宿主启动失败 {}：{}",
            process.status,
            String::from_utf8_lossy(&process.stderr)
        );
        Self::attach(home)?.context("已启动网关宿主，健康检查未通过")
    }

    pub fn attach(home: &Path) -> Result<Option<Self>> {
        let Some(metadata) = load_metadata(home)? else {
            return Ok(None);
        };
        let outcome = probe_runtime(&metadata, home, false)?;
        match outcome {
            GatewayProbeOutcome::GatewayAlive => Ok(Some(Self::from_metadata(metadata)?)),
            GatewayProbeOutcome::GatewayConfirmedDead => Ok(None),
            GatewayProbeOutcome::GatewayUnverifiedTransient => {
                bail!("网关守护进程暂时无法验真，保留其运行状态");
            }
        }
    }

    fn from_metadata(metadata: RuntimeMetadata) -> Result<Self> {
        let admin = read_admin_token(&metadata.home)?;
        ensure!(
            crate::auth::bearer_digest(admin.expose_secret()).as_deref()
                == Some(metadata.admin_token_sha256.as_str()),
            "网关运行元数据与本地令牌不匹配"
        );
        Ok(Self { metadata, admin })
    }

    pub fn client() -> Result<&'static Client> {
        static CLIENT: OnceLock<Result<Client, reqwest::Error>> = OnceLock::new();
        CLIENT
            .get_or_init(|| {
                Client::builder()
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::none())
                    .connect_timeout(PROBE_TIMEOUT)
                    .build()
            })
            .as_ref()
            .context("初始化网关 HTTP 客户端")
    }

    pub fn metadata(&self) -> &RuntimeMetadata {
        &self.metadata
    }

    pub fn probe(&self) -> Result<GatewayProbeOutcome> {
        probe_runtime(&self.metadata, &self.metadata.home, false)
    }

    pub fn reload(&self) -> Result<()> {
        let response = self
            .request(reqwest::Method::POST, "/_arbiter/reload")?
            .timeout(Duration::from_secs(3))
            .send()?;
        if !response.status().is_success() {
            let status = response.status();
            let mut details = String::new();
            response.take(RESPONSE_LIMIT).read_to_string(&mut details)?;
            bail!("网关热重载失败 · HTTP {status} · {details}");
        }
        Ok(())
    }

    pub fn test_node(&self, id: &str) -> Result<()> {
        let response = self
            .request(reqwest::Method::POST, "/_arbiter/nodes/test")?
            .header("x-arbiter-node-id", id)
            .timeout(Duration::from_secs(15))
            .send()?;
        if !response.status().is_success() {
            let status = response.status();
            let mut details = String::new();
            response.take(RESPONSE_LIMIT).read_to_string(&mut details)?;
            bail!("网关节点 {id} 连通测试失败 · HTTP {status} · {details}");
        }
        Ok(())
    }

    pub fn scoped_token(&self, principal: crate::TokenPrincipal) -> Result<SecretToken> {
        let (token, created) =
            crate::auth::cached_scoped_token(&self.metadata.home, &self.admin, principal)?;
        if created
            || self
                .request(reqwest::Method::GET, "/_arbiter/tokens/loaded")?
                .header(
                    "x-arbiter-token-digest",
                    crate::auth::bearer_digest(token.expose_secret()).unwrap(),
                )
                .timeout(PROBE_TIMEOUT)
                .send()?
                .status()
                != StatusCode::NO_CONTENT
        {
            self.request(reqwest::Method::POST, "/_arbiter/tokens/reload")?
                .timeout(Duration::from_secs(3))
                .send()?
                .error_for_status()?;
        }
        Ok(token)
    }

    pub fn shutdown(&self) -> Result<()> {
        ensure!(
            self.probe()? == GatewayProbeOutcome::GatewayAlive,
            "无法验真待停机的网关宿主"
        );
        self.request(reqwest::Method::POST, "/_arbiter/shutdown")?
            .header(
                "x-arbiter-gateway-instance",
                self.metadata.instance_id.to_string(),
            )
            .timeout(Duration::from_secs(1))
            .send()?
            .error_for_status()?;
        for _ in 0..40 {
            if load_metadata(&self.metadata.home)?
                .is_none_or(|observed| observed.instance_id != self.metadata.instance_id)
            {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        bail!("网关已收到停机请求，运行记录仍存在");
    }

    pub(crate) fn stop_unresponsive(home: &Path) -> Result<()> {
        let Some(metadata) = load_metadata(home)? else {
            return Ok(());
        };
        ensure!(metadata.home == home, "无法验证待停止的网关宿主目录");
        let _control = Self::from_metadata(metadata.clone())?;
        let pid = Pid::from_u32(metadata.pid);
        {
            let mut system = process_query()?;
            system.refresh_processes_specifics(
                ProcessesToUpdate::Some(&[pid]),
                true,
                ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
            );
            let Some(process) = system
                .process(pid)
                .filter(|process| process.start_time() == metadata.process_start_time)
            else {
                return Ok(());
            };
            let name = process.name().to_string_lossy();
            let args = process.cmd();
            ensure!(
                matches!(name.as_ref(), "arbiter-ctl" | "arbiter-ctl.exe")
                    && args.get(1).is_some_and(|arg| arg == "gateway")
                    && args.get(2).is_some_and(|arg| arg == "serve")
                    && args.windows(2).any(|pair| pair[0] == "--home"
                        && Path::new(&pair[1])
                            .canonicalize()
                            .is_ok_and(|path| path == home)),
                "网关守护进程的命令与记录不匹配"
            );
            ensure!(process.kill(), "无法停止已验证的无响应网关宿主");
        }
        for _ in 0..40 {
            if running_process(&metadata)?.is_none() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        bail!("已发送停止信号，网关宿主仍在运行")
    }

    pub fn inspector_stream(&self) -> Result<impl BufRead + use<>> {
        let response = self
            .request(reqwest::Method::GET, INSPECTOR_EVENTS_PATH)?
            .send()?
            .error_for_status()?;
        Ok(BufReader::new(response))
    }

    fn request(&self, method: reqwest::Method, path: &str) -> Result<RequestBuilder> {
        Ok(Self::client()?
            .request(
                method,
                format!("http://127.0.0.1:{}{path}", self.metadata.port),
            )
            .bearer_auth(self.admin.expose_secret()))
    }

    fn read_health(&self) -> Result<Option<Health>> {
        let response = self
            .request(reqwest::Method::GET, "/_arbiter/health")?
            .timeout(PROBE_TIMEOUT)
            .send()?;
        if response.status() != StatusCode::OK {
            return Ok(None);
        }
        read_limited_json(response).map(Some)
    }
}

fn read_limited_json(response: Response) -> Result<Health> {
    let bytes = response.take(RESPONSE_LIMIT);
    serde_json::from_reader(bytes).context("网关健康响应格式无效")
}

pub(crate) fn load_metadata(home: &Path) -> Result<Option<RuntimeMetadata>> {
    match read_private(&RuntimeMetadata::path(home), RESPONSE_LIMIT) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if is_not_found(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn running_process(metadata: &RuntimeMetadata) -> Result<Option<String>> {
    #[cfg(unix)]
    {
        let pid = i32::try_from(metadata.pid).context("无效的网关宿主 PID")?;
        ensure!(pid > 0, "无效的网关宿主 PID");
        if unsafe { libc::kill(pid, 0) } != 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ESRCH) {
                return Ok(None);
            }
            return Err(error).context("查询网关宿主 PID");
        }
    }
    let pid = Pid::from_u32(metadata.pid);
    let mut system = process_query()?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing(),
    );
    Ok(system
        .process(pid)
        .filter(|process| process.start_time() == metadata.process_start_time)
        .map(|process| process.name().to_string_lossy().into_owned()))
}

fn process_query() -> Result<std::sync::MutexGuard<'static, System>> {
    PROCESS_QUERY
        .as_ref()
        .context("初始化网关宿主身份查询")?
        .lock()
        .map_err(|_| anyhow::anyhow!("网关宿主身份查询锁不可用"))
}

pub(crate) fn probe_runtime(
    expected: &RuntimeMetadata,
    caller_home: &Path,
    cross_flavor: bool,
) -> Result<GatewayProbeOutcome> {
    use GatewayProbeOutcome::*;

    let Ok(process) = running_process(expected) else {
        return Ok(GatewayUnverifiedTransient);
    };
    let Some(process_name) = process else {
        return Ok(GatewayConfirmedDead);
    };
    let Ok(Some(observed)) = load_metadata(&expected.home) else {
        return Ok(GatewayUnverifiedTransient);
    };
    if observed.instance_id != expected.instance_id
        || observed.pid != expected.pid
        || observed.port != expected.port
        || observed.process_start_time != expected.process_start_time
        || observed.home != expected.home
        || observed.flavor != expected.flavor
    {
        return Ok(GatewayConfirmedDead);
    }
    if observed.protocol_version != PROTOCOL_VERSION {
        return Ok(GatewayUnverifiedTransient);
    }
    if cross_flavor {
        // 跨风味永远不读取对方的控制面令牌。
        let program = process_name.strip_suffix(".exe").unwrap_or(&process_name);
        if !program.starts_with("arbiter-ctl") {
            return Ok(GatewayUnverifiedTransient);
        }
        let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, observed.port);
        return Ok(
            if TcpStream::connect_timeout(&address.into(), PROBE_TIMEOUT).is_ok() {
                GatewayAlive
            } else {
                GatewayUnverifiedTransient
            },
        );
    }
    if caller_home.canonicalize().ok().as_deref() != Some(observed.home.as_path()) {
        return Ok(GatewayUnverifiedTransient);
    }
    let Ok(control) = GatewayControl::from_metadata(observed) else {
        return Ok(GatewayUnverifiedTransient);
    };
    Ok(match control.read_health() {
        Ok(Some(health))
            if health.instance_id != expected.instance_id || health.home != expected.home =>
        {
            GatewayConfirmedDead
        }
        Ok(Some(health))
            if health.ok
                && health.pid == expected.pid
                && health.port == expected.port
                && health.flavor == expected.flavor =>
        {
            GatewayAlive
        }
        _ => GatewayUnverifiedTransient,
    })
}
