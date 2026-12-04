use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result};
use mlua::{Function, Lua, LuaSerdeExt, RegistryKey, Table, Value};

use crate::provider::{
    CliProvider, builtin_shell_provider, check_provider_available, check_provider_installed,
    delete_or_disable_provider_toml, ensure_and_load_providers, init_or_load_env_probe,
    refresh_env_probe_disk, save_provider_toml,
};
use crate::schema::{
    PluginActionResult, PluginManifest, PluginPanelMeta, PluginRenderContext, UiNode,
};

struct RegisteredPanel {
    meta: PluginPanelMeta,
    render_fn: RegistryKey,
    action_fn: Option<RegistryKey>,
}

struct RegisteredEventHook {
    event: String,
    callback: RegistryKey,
}

struct HostInner {
    lua: Lua,
    arbiter_home: PathBuf,
    providers_dir: PathBuf,
    manifests: Vec<PluginManifest>,
    providers: Vec<CliProvider>,
    lua_providers: Vec<CliProvider>,
    cached_status: Vec<(CliProvider, Option<PathBuf>)>,
    panels: Vec<RegisteredPanel>,
    event_hooks: Vec<RegisteredEventHook>,
}

/// 通用低内存插件宿主（内置 Luau 安全沙箱 + TOML CLI Provider + 原生 UiNode）
pub struct PluginHost {
    inner: Mutex<HostInner>,
}

impl PluginHost {
    /// 初始化插件体系：加载 providers 与用户 Luau 插件，并直读环境探测缓存
    pub fn load_from_home(arbiter_home: &Path) -> Result<Self> {
        let providers_dir = arbiter_home.join("providers");
        let mut providers = ensure_and_load_providers(&providers_dir)?;

        let plugins_dir = arbiter_home.join("plugins");
        cleanup_legacy_builtin_sample_plugin(&plugins_dir);

        let lua = Lua::new();
        // 开启 Luau 沙箱模式，隔离全局污染并保证极低内存
        lua.sandbox(true)
            .map_err(|e| anyhow::anyhow!("开启 Luau 沙箱失败: {e}"))?;

        let collector_panels: std::sync::Arc<Mutex<Vec<RegisteredPanel>>> =
            std::sync::Arc::new(Mutex::new(Vec::new()));
        let collector_providers: std::sync::Arc<Mutex<Vec<CliProvider>>> =
            std::sync::Arc::new(Mutex::new(Vec::new()));
        let collector_hooks: std::sync::Arc<Mutex<Vec<RegisteredEventHook>>> =
            std::sync::Arc::new(Mutex::new(Vec::new()));

        let api = lua
            .create_table()
            .map_err(|e| anyhow::anyhow!("创建 arbiter 宿主表失败: {e}"))?;

        {
            let panels_ref = collector_panels.clone();
            let reg_panel = lua
                .create_function(move |lua, (panel_id, opts): (String, Table)| {
                    let title: String = opts
                        .get::<String>("title")
                        .unwrap_or_else(|_| panel_id.clone());
                    let plugin_id: String = opts
                        .get::<String>("plugin_id")
                        .unwrap_or_else(|_| "custom".to_string());
                    let render: Function = opts.get("render")?;
                    let render_key = lua.create_registry_value(render)?;
                    let action_key = match opts.get::<Option<Function>>("on_action")? {
                        Some(f) => Some(lua.create_registry_value(f)?),
                        None => None,
                    };
                    if let Ok(mut list) = panels_ref.lock() {
                        list.push(RegisteredPanel {
                            meta: PluginPanelMeta {
                                plugin_id,
                                panel_id,
                                title,
                            },
                            render_fn: render_key,
                            action_fn: action_key,
                        });
                    }
                    Ok(())
                })
                .map_err(|e| anyhow::anyhow!("注册 register_panel 失败: {e}"))?;
            api.set("register_panel", reg_panel)
                .map_err(|e| anyhow::anyhow!("设置 register_panel 失败: {e}"))?;
        }

        {
            let providers_ref = collector_providers.clone();
            let reg_provider = lua
                .create_function(move |lua, val: Value| {
                    let provider: CliProvider = lua.from_value(val)?;
                    if let Ok(mut list) = providers_ref.lock() {
                        list.push(provider);
                    }
                    Ok(())
                })
                .map_err(|e| anyhow::anyhow!("注册 register_provider 失败: {e}"))?;
            api.set("register_provider", reg_provider)
                .map_err(|e| anyhow::anyhow!("设置 register_provider 失败: {e}"))?;
        }

        {
            let hooks_ref = collector_hooks.clone();
            let on_event = lua
                .create_function(move |lua, (event, cb): (String, Function)| {
                    let key = lua.create_registry_value(cb)?;
                    if let Ok(mut list) = hooks_ref.lock() {
                        list.push(RegisteredEventHook {
                            event,
                            callback: key,
                        });
                    }
                    Ok(())
                })
                .map_err(|e| anyhow::anyhow!("注册 on_event 失败: {e}"))?;
            api.set("on_event", on_event)
                .map_err(|e| anyhow::anyhow!("设置 on_event 失败: {e}"))?;
        }

        lua.globals()
            .set("arbiter", api)
            .map_err(|e| anyhow::anyhow!("挂载全局变量 arbiter 失败: {e}"))?;

        let mut manifests = Vec::new();
        if plugins_dir.is_dir() {
            for entry in fs::read_dir(&plugins_dir)?.flatten() {
                let pdir = entry.path();
                if !pdir.is_dir() {
                    continue;
                }
                let manifest_path = pdir.join("manifest.toml");
                let script_path = pdir.join("init.luau");
                if !manifest_path.exists() || !script_path.exists() {
                    continue;
                }
                let raw_manifest = fs::read_to_string(&manifest_path).with_context(|| {
                    format!("读取插件 manifest 失败: {}", manifest_path.display())
                })?;
                let manifest: PluginManifest =
                    toml::from_str(&raw_manifest).with_context(|| {
                        format!("解析插件 manifest 失败: {}", manifest_path.display())
                    })?;

                let script = fs::read_to_string(&script_path)
                    .with_context(|| format!("读取插件脚本失败: {}", script_path.display()))?;
                lua.load(&script)
                    .set_name(manifest.id.as_str())
                    .exec()
                    .map_err(|e| anyhow::anyhow!("执行 Luau 插件 {} 失败: {e}", manifest.id))?;
                manifests.push(manifest);
            }
        }

        let lua_providers = collector_providers
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        for p in &lua_providers {
            if !providers.iter().any(|old| old.id == p.id) {
                providers.push(p.clone());
            }
        }

        let panels = collector_panels
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default();
        let event_hooks = collector_hooks
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default();

        let bins: Vec<String> = providers.iter().map(|p| p.bin.clone()).collect();
        init_or_load_env_probe(arbiter_home, &bins);
        let cached_status: Vec<(CliProvider, Option<PathBuf>)> = providers
            .iter()
            .map(|p| (p.clone(), check_provider_installed(p)))
            .collect();

        Ok(Self {
            inner: Mutex::new(HostInner {
                lua,
                arbiter_home: arbiter_home.to_path_buf(),
                providers_dir,
                manifests,
                providers,
                lua_providers,
                cached_status,
                panels,
                event_hooks,
            }),
        })
    }

    pub fn providers_dir(&self) -> PathBuf {
        self.inner
            .lock()
            .map(|g| g.providers_dir.clone())
            .unwrap_or_default()
    }

    pub fn providers(&self) -> Vec<CliProvider> {
        self.inner
            .lock()
            .map(|g| g.providers.clone())
            .unwrap_or_default()
    }

    /// 仅返回已安装、已启用且满足必需环境变量的 AI CLI Provider
    pub fn available_providers(&self) -> Vec<CliProvider> {
        self.inner
            .lock()
            .map(|g| {
                g.providers
                    .iter()
                    .filter(|p| p.id != "shell" && check_provider_available(p).is_some())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 返回所有 Provider 及其本机物理安装探测状态（Some(绝对路径) 表示已安装，不受 enabled 开关影响）
    pub fn all_providers_status(&self) -> Vec<(CliProvider, Option<PathBuf>)> {
        self.inner
            .lock()
            .map(|g| g.cached_status.clone())
            .unwrap_or_default()
    }

    /// 重新读取 providers/*.toml 并刷新本机环境探测缓存
    pub fn reload_providers(&self) -> Result<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| anyhow::anyhow!("插件宿主锁异常: {e}"))?;
        let mut providers = ensure_and_load_providers(&guard.providers_dir)?;
        let lua_extras = guard.lua_providers.clone();
        for p in lua_extras {
            if !providers.iter().any(|old| old.id == p.id) {
                providers.push(p);
            }
        }
        let bins: Vec<String> = providers.iter().map(|p| p.bin.clone()).collect();
        refresh_env_probe_disk(&guard.arbiter_home, &bins);
        guard.cached_status = providers
            .iter()
            .map(|p| (p.clone(), check_provider_installed(p)))
            .collect();
        guard.providers = providers;
        Ok(())
    }

    /// 新增或更新 Provider 并持久化到 TOML
    pub fn upsert_provider(&self, provider: CliProvider) -> Result<()> {
        let dir = self.providers_dir();
        save_provider_toml(&dir, &provider)?;
        self.reload_providers()
    }

    /// 切换指定 Provider 的启用状态
    pub fn toggle_provider_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        let mut provider = self
            .find_provider(id)
            .with_context(|| format!("未找到 CLI Provider: {id}"))?;
        provider.enabled = enabled;
        self.upsert_provider(provider)
    }

    /// 删除用户自定义 Provider 或禁用内置 Provider
    pub fn delete_or_disable_provider(&self, id: &str) -> Result<()> {
        let dir = self.providers_dir();
        let existing = self.find_provider(id);
        delete_or_disable_provider_toml(&dir, id, existing.as_ref())?;
        self.reload_providers()
    }

    pub fn find_provider(&self, id: &str) -> Option<CliProvider> {
        if id == "shell" {
            return Some(builtin_shell_provider());
        }
        self.inner
            .lock()
            .ok()?
            .providers
            .iter()
            .find(|p| p.id == id)
            .cloned()
    }

    pub fn manifests(&self) -> Vec<PluginManifest> {
        self.inner
            .lock()
            .map(|g| g.manifests.clone())
            .unwrap_or_default()
    }

    pub fn panels(&self) -> Vec<PluginPanelMeta> {
        self.inner
            .lock()
            .map(|g| g.panels.iter().map(|p| p.meta.clone()).collect())
            .unwrap_or_default()
    }

    /// 渲染指定插件面板的 GPUI 原生 UiNode 声明树
    pub fn render_panel(&self, panel_id: &str, ctx: &PluginRenderContext) -> Result<UiNode> {
        let guard = self
            .inner
            .lock()
            .map_err(|e| anyhow::anyhow!("插件宿主锁异常: {e}"))?;
        let panel = guard
            .panels
            .iter()
            .find(|p| p.meta.panel_id == panel_id)
            .with_context(|| format!("未找到插件面板: {panel_id}"))?;

        let func: Function = guard
            .lua
            .registry_value(&panel.render_fn)
            .map_err(|e| anyhow::anyhow!("读取面板 render 函数失败: {e}"))?;
        let lua_ctx = guard
            .lua
            .to_value(ctx)
            .map_err(|e| anyhow::anyhow!("序列化上下文到 Luau 失败: {e}"))?;
        let ret: Value = func
            .call(lua_ctx)
            .map_err(|e| anyhow::anyhow!("执行面板 render 失败: {e}"))?;
        let node: UiNode = guard
            .lua
            .from_value(ret)
            .map_err(|e| anyhow::anyhow!("解析插件返回的 UiNode 结构失败: {e}"))?;
        Ok(node)
    }

    /// 分发面板按钮点击/交互事件
    pub fn dispatch_action(
        &self,
        panel_id: &str,
        action: &str,
        payload: Option<&str>,
        form_state: &HashMap<String, String>,
    ) -> Result<PluginActionResult> {
        let guard = self
            .inner
            .lock()
            .map_err(|e| anyhow::anyhow!("插件宿主锁异常: {e}"))?;
        let panel = guard
            .panels
            .iter()
            .find(|p| p.meta.panel_id == panel_id)
            .with_context(|| format!("未找到插件面板: {panel_id}"))?;
        let Some(action_key) = &panel.action_fn else {
            return Ok(PluginActionResult::default());
        };
        let func: Function = guard
            .lua
            .registry_value(action_key)
            .map_err(|e| anyhow::anyhow!("读取面板 on_action 函数失败: {e}"))?;
        let req = serde_json::json!({
            "action": action,
            "payload": payload,
            "form_state": form_state,
        });
        let lua_req = guard
            .lua
            .to_value(&req)
            .map_err(|e| anyhow::anyhow!("序列化动作请求失败: {e}"))?;
        let ret: Value = func
            .call(lua_req)
            .map_err(|e| anyhow::anyhow!("执行面板 on_action 失败: {e}"))?;
        if ret.is_nil() {
            return Ok(PluginActionResult::default());
        }
        let result: PluginActionResult = guard
            .lua
            .from_value(ret)
            .map_err(|e| anyhow::anyhow!("解析 PluginActionResult 失败: {e}"))?;
        Ok(result)
    }

    /// 触发生命周期事件钩子
    pub fn emit_event(&self, event: &str, detail: &serde_json::Value) {
        let Ok(guard) = self.inner.lock() else {
            return;
        };
        let Ok(lua_detail) = guard.lua.to_value(detail) else {
            return;
        };
        for hook in &guard.event_hooks {
            if hook.event == event
                && let Ok(cb) = guard.lua.registry_value::<Function>(&hook.callback)
            {
                let _ = cb.call::<()>(lua_detail.clone());
            }
        }
    }
}

/// 自动清理旧版释放的内置演示插件「协同战术板」，保留用户自定义的其他插件
fn cleanup_legacy_builtin_sample_plugin(plugins_dir: &Path) {
    let sample_dir = plugins_dir.join("swarm-playbook");
    let manifest_path = sample_dir.join("manifest.toml");
    if let Ok(raw) = fs::read_to_string(&manifest_path)
        && raw.contains("swarm-playbook")
        && raw.contains("多 Agent 协同战术板")
    {
        let _ = fs::remove_dir_all(sample_dir);
    }
}
