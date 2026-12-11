use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use arbiter_library::mcp::{McpDiscoveredTool, McpProbeResult, McpTransport};

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Transport {
    Stdio,
    Sse,
    Http,
}

pub(super) struct McpEditor {
    existing: bool,
    id: Entity<InputState>,
    address: Entity<InputState>,
    transport: Transport,
    args: Vec<Entity<InputState>>,
    pairs: Vec<(Entity<InputState>, Entity<InputState>)>,
    targets: BTreeSet<String>,
    always_load: bool,
    always_load_tools: BTreeSet<String>,
    tools: Option<Vec<McpDiscoveredTool>>,
    pending: Option<Arc<AtomicBool>>,
    error: Option<String>,
}

impl Drop for McpEditor {
    fn drop(&mut self) {
        if let Some(flag) = &self.pending {
            flag.store(true, Ordering::Release);
        }
    }
}

impl McpEditor {
    fn new(server: Option<McpServer>, window: &mut Window, cx: &mut Context<ArbiterApp>) -> Self {
        let existing = server.is_some();
        let (id, targets, always_load, always_load_tools, transport) = match server {
            Some(server) => (
                server.id,
                server.targets,
                server.always_load,
                server.always_load_tools,
                server.transport,
            ),
            None => (
                String::new(),
                BTreeSet::new(),
                false,
                BTreeSet::new(),
                McpTransport::Stdio {
                    command: String::new(),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                },
            ),
        };
        let (transport, address, args, pairs) = match transport {
            McpTransport::Stdio { command, args, env } => (Transport::Stdio, command, args, env),
            McpTransport::Sse { url, headers } => (Transport::Sse, url, Vec::new(), headers),
            McpTransport::StreamableHttp { url, headers } => {
                (Transport::Http, url, Vec::new(), headers)
            }
        };
        Self {
            existing,
            id: new_input(id, window, cx),
            address: new_input(address, window, cx),
            transport,
            args: args
                .into_iter()
                .map(|arg| new_input(arg, window, cx))
                .collect(),
            pairs: pairs
                .into_iter()
                .map(|(key, value)| (new_input(key, window, cx), new_input(value, window, cx)))
                .collect(),
            targets,
            always_load,
            always_load_tools,
            tools: None,
            pending: None,
            error: None,
        }
    }

    fn server(&self, cx: &App) -> Result<McpServer> {
        let address = self.address.read(cx).value().trim().to_owned();
        let mut pairs = BTreeMap::new();
        for (key, value) in &self.pairs {
            let key = key.read(cx).value().trim().to_owned();
            if key.is_empty() {
                bail!("请输入环境变量或请求头的名称");
            }
            if pairs
                .insert(key, value.read(cx).value().to_string())
                .is_some()
            {
                bail!("环境变量或请求头名称重复");
            }
        }
        let transport = match self.transport {
            Transport::Stdio => McpTransport::Stdio {
                command: address,
                args: self
                    .args
                    .iter()
                    .map(|arg| arg.read(cx).value().to_string())
                    .collect(),
                env: pairs,
            },
            Transport::Sse => McpTransport::Sse {
                url: address,
                headers: pairs,
            },
            Transport::Http => McpTransport::StreamableHttp {
                url: address,
                headers: pairs,
            },
        };
        Ok(McpServer {
            id: self.id.read(cx).value().trim().to_owned(),
            targets: self.targets.clone(),
            transport,
            always_load: self.always_load,
            always_load_tools: self.always_load_tools.clone(),
        })
    }
}

impl ArbiterApp {
    fn edit_mcp(&mut self, server: Option<McpServer>, window: &mut Window, cx: &mut Context<Self>) {
        self.library_center.mcp_editor = Some(McpEditor::new(server, window, cx));
        cx.notify();
    }

    fn save_mcp(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.library_center.mcp_editor.as_mut() else {
            return;
        };
        let server = match editor.server(cx) {
            Ok(server) => server,
            Err(error) => {
                editor.error = Some(format!("{error:#}"));
                cx.notify();
                return;
            }
        };
        self.run_library(false, cx, move |layout, _| {
            McpStore::new(layout.clone()).save(&server)?;
            Ok(JobResult {
                close_editor: true,
                ..JobResult::changed("MCP 配置已保存")
            })
        });
    }

    fn probe_mcp(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.library_center.mcp_editor.as_mut() else {
            return;
        };
        if editor.pending.is_some() {
            return;
        }
        let server = match editor.server(cx) {
            Ok(server) => server,
            Err(error) => {
                editor.error = Some(format!("{error:#}"));
                cx.notify();
                return;
            }
        };
        editor.tools = None;
        editor.error = None;
        let cancel = Arc::new(AtomicBool::new(false));
        editor.pending = Some(cancel.clone());
        cx.spawn(async move |app, cx| {
            let flag = cancel.clone();
            let result = cx
                .background_executor()
                .spawn(async move { probe_server(&server, &flag) })
                .await;
            let _ = app.update(cx, |app, cx| {
                let Some(editor) = app.library_center.mcp_editor.as_mut().filter(|editor| {
                    editor
                        .pending
                        .as_ref()
                        .is_some_and(|pending| Arc::ptr_eq(pending, &cancel))
                }) else {
                    return;
                };
                editor.pending = None;
                match result {
                    Ok(result) if result.ok => editor.tools = Some(result.tools),
                    Ok(result) => {
                        editor.error = result.error.or_else(|| Some("MCP 探测失败".into()))
                    }
                    Err(error) => editor.error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

fn probe_server(server: &McpServer, cancel: &AtomicBool) -> Result<McpProbeResult> {
    let home = arbiter_workspace::arbiter_home();
    let file = if cfg!(windows) {
        "arbiter-ctl.exe"
    } else {
        "arbiter-ctl"
    };
    let mut command = Command::new(home.join("bin").join(file));
    command
        .args(["library", "mcp", "probe", "--stdin-json"])
        .env("ARBITER_HOME", &home)
        .env("ARBITER_MCP_PROBE_CANCEL_ON_EOF", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut request = serde_json::to_vec(server)?;
    request.push(b'\n');
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut child = command.spawn().context("启动 arbiter-ctl MCP 探测失败")?;
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let (send_stdin, receive_stdin) = mpsc::channel();
    let write = std::thread::spawn(move || {
        stdin.write_all(&request)?;
        let _ = send_stdin.send(stdin);
        std::io::Result::Ok(())
    });
    let output = std::thread::spawn(move || {
        let mut data = Vec::new();
        Read::by_ref(&mut stdout)
            .take(12 * 1024 * 1024 + 1)
            .read_to_end(&mut data)?;
        std::io::Result::Ok(data)
    });
    let errors = std::thread::spawn(move || {
        let mut data = Vec::new();
        Read::by_ref(&mut stderr)
            .take(1024 * 1024 + 1)
            .read_to_end(&mut data)?;
        std::io::Result::Ok(data)
    });
    let mut received = false;
    let mut stdin = None;
    let mut cancel_deadline = None;
    let status = loop {
        if !received && let Ok(pipe) = receive_stdin.try_recv() {
            stdin = Some(pipe);
            received = true;
        }
        let now = Instant::now();
        if cancel.load(Ordering::Acquire) && received {
            drop(stdin.take());
            cancel_deadline.get_or_insert(now + Duration::from_secs(1));
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if now < cancel_deadline.unwrap_or(deadline).min(deadline) => {
                std::thread::sleep(Duration::from_millis(25));
            }
            outcome => {
                let _ = child.kill();
                child.wait().context("回收 MCP 探测进程失败")?;
                break match outcome {
                    Err(error) => Err(error).context("等待 MCP 探测进程失败"),
                    _ if cancel.load(Ordering::Acquire) => Err(anyhow::anyhow!("MCP 探测已取消")),
                    _ => Err(anyhow::anyhow!("MCP 探测超过 20 秒")),
                };
            }
        }
    };
    let written = write
        .join()
        .map_err(|_| anyhow::anyhow!("MCP 探测输入线程终止"))?;
    let output = output
        .join()
        .map_err(|_| anyhow::anyhow!("MCP 探测输出线程终止"))??;
    let errors = errors
        .join()
        .map_err(|_| anyhow::anyhow!("MCP 探测错误读取线程终止"))??;
    let status = status?;
    let result = serde_json::from_slice::<McpProbeResult>(&output);
    if !status.success() {
        if let Ok(result) = result
            && !result.ok
        {
            return Ok(result);
        }
        bail!(
            "MCP 探测失败 ({status})：{}",
            String::from_utf8_lossy(&errors)
        );
    }
    written?;
    result.context("解析 MCP 探测结果失败")
}

pub(super) fn render_page(
    app: &ArbiterApp,
    data: &LibraryData,
    busy: bool,
    cx: &mut Context<ArbiterApp>,
) -> Div {
    let mut toolbar = h_flex().gap_2().flex_wrap();
    for (index, (mode, label)) in [
        (McpMode::Direct, "直写各 Agent 配置"),
        (McpMode::Router, "MCP Router 统一路由"),
    ]
    .into_iter()
    .enumerate()
    {
        toolbar = toolbar.child(
            Button::new(("mcp-mode", index))
                .ghost()
                .small()
                .selected(mode == data.mcp_mode)
                .label(label)
                .disabled(busy || mode == data.mcp_mode)
                .on_click(cx.listener(move |app, _, _, cx| {
                    app.run_library(false, cx, move |layout, _| {
                        McpStore::new(layout.clone()).set_mode(mode)?;
                        Ok(JobResult::changed(
                            "MCP 模式已保存，点击同步更新各 Agent 配置",
                        ))
                    });
                })),
        );
    }
    let mut page = v_flex().gap_3().child(
        toolbar.child(
            action("new-mcp", "添加服务", busy)
                .on_click(cx.listener(|app, _, window, cx| app.edit_mcp(None, window, cx))),
        ),
    );
    if let Some(editor) = &app.library_center.mcp_editor {
        page = page.child(render_editor(editor, busy, cx));
    }
    for server in &data.mcp_servers {
        let edit = server.clone();
        let remove = server.id.clone();
        page = page.child(
            card(cx)
                .child(div().font_semibold().child(server.id.clone()))
                .child(div().text_sm().child(target_text(&server.targets)))
                .child(if data.mcp_mode == McpMode::Router {
                    v_flex().gap_1().children(
                        server
                            .targets
                            .iter()
                            .filter(|agent| agent.as_str() != "public-sandbox")
                            .map(|agent| {
                                receipts(
                                    data,
                                    &format!("library-mcp/router/{agent}"),
                                    &BTreeSet::from([agent.clone()]),
                                    cx,
                                )
                            }),
                    )
                } else {
                    receipts(
                        data,
                        &format!("library-mcp/direct/{}", server.id),
                        &server.targets,
                        cx,
                    )
                })
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            action(format!("edit-mcp-{}", server.id), "配置与工具", busy).on_click(
                                cx.listener(move |app, _, window, cx| {
                                    app.edit_mcp(Some(edit.clone()), window, cx)
                                }),
                            ),
                        )
                        .child(
                            action(format!("remove-mcp-{}", server.id), "删除", busy).on_click(
                                cx.listener(move |app, _, _, cx| {
                                    let id = remove.clone();
                                    app.run_library(false, cx, move |layout, _| {
                                        McpStore::new(layout.clone()).remove(&id)?;
                                        Ok(JobResult::changed(
                                            "MCP 服务已删除，点击同步撤出各 Agent 配置",
                                        ))
                                    });
                                }),
                            ),
                        ),
                ),
        );
    }
    page
}

fn render_editor(editor: &McpEditor, busy: bool, cx: &mut Context<ArbiterApp>) -> Div {
    let probing = editor.pending.is_some();
    let mut modes = h_flex().gap_2().flex_wrap();
    for (index, (transport, label)) in [
        (Transport::Stdio, "Stdio"),
        (Transport::Sse, "SSE"),
        (Transport::Http, "Streamable HTTP"),
    ]
    .into_iter()
    .enumerate()
    {
        modes = modes.child(
            Button::new(("mcp-transport", index))
                .ghost()
                .small()
                .selected(editor.transport == transport)
                .label(label)
                .disabled(probing || editor.transport == transport)
                .on_click(cx.listener(move |app, _, window, cx| {
                    if let Some(editor) = app.library_center.mcp_editor.as_mut() {
                        editor.transport = transport;
                        editor.address = new_input(String::new(), window, cx);
                        editor.args.clear();
                        editor.pairs.clear();
                        editor.tools = None;
                        cx.notify();
                    }
                })),
        );
    }
    let mut page = card(cx)
        .child(div().font_semibold().child("MCP 服务"))
        .child(if editor.existing {
            div()
                .text_sm()
                .child(editor.id.read(cx).value().to_string())
        } else {
            field("服务 ID", &editor.id)
        })
        .child(modes)
        .child(field(
            if editor.transport == Transport::Stdio {
                "命令"
            } else {
                "URL"
            },
            &editor.address,
        ));
    if editor.transport == Transport::Stdio {
        page = page.child(div().text_sm().child("命令参数"));
        for (i, arg) in editor.args.iter().enumerate() {
            page =
                page.child(
                    h_flex()
                        .gap_2()
                        .child(Input::new(arg).with_size(Size::Small).flex_1())
                        .child(action(("mcp-remove-arg", i), "移除", probing).on_click(
                            cx.listener(move |app, _, _, cx| {
                                if let Some(editor) = app.library_center.mcp_editor.as_mut() {
                                    editor.args.remove(i);
                                    cx.notify();
                                }
                            }),
                        )),
                );
        }
        page = page.child(
            action("mcp-add-arg", "添加参数", probing).on_click(cx.listener(
                |app, _, window, cx| {
                    if let Some(editor) = app.library_center.mcp_editor.as_mut() {
                        editor.args.push(new_input(String::new(), window, cx));
                        cx.notify();
                    }
                },
            )),
        );
    }
    let section = if editor.transport == Transport::Stdio {
        "环境变量"
    } else {
        "HTTP 请求头"
    };
    page = page.child(div().text_sm().child(section));
    for (i, (key, value)) in editor.pairs.iter().enumerate() {
        page = page.child(
            h_flex()
                .gap_2()
                .items_end()
                .child(field("名称", key).flex_1())
                .child(field("值", value).flex_1())
                .child(
                    action(("mcp-remove-pair", i), "移除", probing).on_click(cx.listener(
                        move |app, _, _, cx| {
                            if let Some(editor) = app.library_center.mcp_editor.as_mut() {
                                editor.pairs.remove(i);
                                cx.notify();
                            }
                        },
                    )),
                ),
        );
    }
    page = page.child(
        action("mcp-add-pair", format!("添加{section}"), probing).on_click(cx.listener(
            |app, _, window, cx| {
                if let Some(editor) = app.library_center.mcp_editor.as_mut() {
                    editor.pairs.push((
                        new_input(String::new(), window, cx),
                        new_input(String::new(), window, cx),
                    ));
                    cx.notify();
                }
            },
        )),
    );
    let mut agents = h_flex().gap_1().flex_wrap();
    for (i, (id, label)) in AGENTS
        .into_iter()
        .chain([("public-sandbox", "公共沙箱")])
        .enumerate()
    {
        agents = agents.child(
            Button::new(("mcp-agent", i))
                .ghost()
                .small()
                .label(label)
                .selected(editor.targets.contains(id))
                .on_click(cx.listener(move |app, _, _, cx| {
                    if let Some(editor) = app.library_center.mcp_editor.as_mut() {
                        if !editor.targets.remove(id) {
                            editor.targets.insert(id.to_owned());
                        }
                        cx.notify();
                    }
                })),
        );
    }
    page = page
        .child(agents)
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child("勾选公共沙箱后，Router 可将服务用于公共沙箱配置。"),
        )
        .child(
            action(
                "mcp-probe",
                if probing {
                    "探测中…"
                } else {
                    "探测连接与工具"
                },
                probing,
            )
            .on_click(cx.listener(|app, _, _, cx| app.probe_mcp(cx))),
        );
    if let Some(error) = editor.error.clone() {
        page = page.child(div().text_color(cx.theme().danger).child(error));
    }
    if let Some(tools) = &editor.tools {
        page = page.child(
            div()
                .text_sm()
                .child(format!("已连接 · {} 个工具", tools.len())),
        );
        if editor.always_load {
            page = page.child(action("mcp-per-tool", "改为逐工具展开", false).on_click(
                cx.listener(|app, _, _, cx| {
                    if let Some(editor) = app.library_center.mcp_editor.as_mut() {
                        editor.always_load = false;
                        if let Some(tools) = &editor.tools {
                            editor
                                .always_load_tools
                                .extend(tools.iter().map(|tool| tool.name.clone()));
                        }
                        cx.notify();
                    }
                }),
            ));
        }
        for (index, tool) in tools.iter().enumerate() {
            let name = tool.name.clone();
            let checked = editor.always_load || editor.always_load_tools.contains(&name);
            page = page.child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new(("mcp-tool-load", index))
                            .ghost()
                            .small()
                            .label(if checked {
                                "☑ 默认展开"
                            } else {
                                "☐ 默认展开"
                            })
                            .selected(checked)
                            .disabled(editor.always_load)
                            .on_click(cx.listener(move |app, _, _, cx| {
                                if let Some(editor) = app.library_center.mcp_editor.as_mut() {
                                    if !editor.always_load_tools.remove(&name) {
                                        editor.always_load_tools.insert(name.clone());
                                    }
                                    cx.notify();
                                }
                            })),
                    )
                    .child(div().text_sm().child(tool.name.clone()))
                    .children(
                        tool.description
                            .clone()
                            .map(|description| div().text_xs().child(description)),
                    ),
            );
        }
    }
    page.child(
        h_flex()
            .gap_2()
            .child(
                Button::new("mcp-save")
                    .primary()
                    .small()
                    .label("保存")
                    .disabled(busy || probing)
                    .on_click(cx.listener(|app, _, _, cx| app.save_mcp(cx))),
            )
            .child(
                action("mcp-cancel", "关闭", false).on_click(cx.listener(|app, _, _, cx| {
                    app.library_center.mcp_editor = None;
                    cx.notify();
                })),
            ),
    )
}
