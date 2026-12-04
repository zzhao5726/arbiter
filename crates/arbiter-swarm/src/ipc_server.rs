use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use anyhow::{Context, Result};

use crate::hub::SwarmHub;
use crate::protocol::{IpcRequestEnvelope, IpcResponse};

/// 跨平台本地 IPC 服务（Unix 走 Domain Socket，Windows 走 127.0.0.1 回环 TCP + Token）
pub struct IpcServer {
    pub endpoint: String,
    sock_path: Option<PathBuf>,
    running: Arc<AtomicBool>,
}

impl IpcServer {
    pub fn start(arbiter_home: &Path, hub: Arc<SwarmHub>) -> Result<Self> {
        let running = Arc::new(AtomicBool::new(true));

        #[cfg(unix)]
        {
            use std::os::unix::net::UnixListener;
            let run_dir = arbiter_home.join("run");
            fs::create_dir_all(&run_dir)
                .with_context(|| format!("创建 IPC 运行目录失败: {}", run_dir.display()))?;
            let sock_path = run_dir.join(format!("arbiter-{}.sock", std::process::id()));
            if sock_path.exists() {
                let _ = fs::remove_file(&sock_path);
            }
            let listener = UnixListener::bind(&sock_path)
                .with_context(|| format!("绑定 Unix Socket 失败: {}", sock_path.display()))?;
            let endpoint = sock_path.to_string_lossy().to_string();
            hub.set_ipc_info(endpoint.clone());

            let run_flag = running.clone();
            thread::spawn(move || {
                for stream in listener.incoming() {
                    if !run_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Ok(mut s) = stream {
                        let hub_ref = hub.clone();
                        thread::spawn(move || {
                            let mut reader = BufReader::new(match s.try_clone() {
                                Ok(c) => c,
                                Err(_) => return,
                            });
                            let mut line = String::new();
                            if reader.read_line(&mut line).is_ok() && !line.trim().is_empty() {
                                let resp = match serde_json::from_str::<IpcRequestEnvelope>(&line) {
                                    Ok(env) => hub_ref.handle_ipc(env),
                                    Err(e) => IpcResponse::err(format!("解析 IPC 请求失败: {e}")),
                                };
                                if let Ok(raw) = serde_json::to_string(&resp) {
                                    let _ = writeln!(s, "{raw}");
                                }
                            }
                        });
                    }
                }
            });

            Ok(Self {
                endpoint,
                sock_path: Some(sock_path),
                running,
            })
        }

        #[cfg(not(unix))]
        {
            use std::net::TcpListener;
            let _ = arbiter_home;
            let listener = TcpListener::bind("127.0.0.1:0").context("绑定本地 IPC 端口失败")?;
            let endpoint = listener.local_addr()?.to_string();
            hub.set_ipc_info(endpoint.clone());

            let run_flag = running.clone();
            thread::spawn(move || {
                for stream in listener.incoming() {
                    if !run_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Ok(mut s) = stream {
                        let hub_ref = hub.clone();
                        thread::spawn(move || {
                            let mut reader = BufReader::new(match s.try_clone() {
                                Ok(c) => c,
                                Err(_) => return,
                            });
                            let mut line = String::new();
                            if reader.read_line(&mut line).is_ok() && !line.trim().is_empty() {
                                let resp = match serde_json::from_str::<IpcRequestEnvelope>(&line) {
                                    Ok(env) => hub_ref.handle_ipc(env),
                                    Err(e) => IpcResponse::err(format!("解析 IPC 请求失败: {e}")),
                                };
                                if let Ok(raw) = serde_json::to_string(&resp) {
                                    let _ = writeln!(s, "{raw}");
                                }
                            }
                        });
                    }
                }
            });

            Ok(Self {
                endpoint,
                sock_path: None,
                running,
            })
        }
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(p) = &self.sock_path {
            let _ = fs::remove_file(p);
        }
    }
}

/// IPC 客户端单次请求发送（供 arbiter-ctl 与自检使用）
pub fn send_ipc_request(endpoint: &str, envelope: &IpcRequestEnvelope) -> Result<IpcResponse> {
    let line = serde_json::to_string(envelope)?;

    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        let mut stream = UnixStream::connect(endpoint)
            .with_context(|| format!("连接 Arbiter IPC 失败: {endpoint}"))?;
        writeln!(stream, "{line}")?;
        stream.flush()?;
        let mut reader = BufReader::new(stream);
        let mut resp_line = String::new();
        reader.read_line(&mut resp_line)?;
        let resp: IpcResponse = serde_json::from_str(&resp_line)
            .with_context(|| format!("解析 Arbiter IPC 响应失败: {resp_line}"))?;
        Ok(resp)
    }

    #[cfg(not(unix))]
    {
        use std::net::TcpStream;
        let mut stream = TcpStream::connect(endpoint)
            .with_context(|| format!("连接 Arbiter IPC 失败: {endpoint}"))?;
        writeln!(stream, "{line}")?;
        stream.flush()?;
        let mut reader = BufReader::new(stream);
        let mut resp_line = String::new();
        reader.read_line(&mut resp_line)?;
        let resp: IpcResponse = serde_json::from_str(&resp_line)
            .with_context(|| format!("解析 Arbiter IPC 响应失败: {resp_line}"))?;
        Ok(resp)
    }
}
