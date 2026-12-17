use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// 插件静态元信息（manifest.toml）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
}

/// 纯 GPUI 原生声明式 UI 组件树节点（无 WebView，由宿主直接绘制）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiNode {
    VStack {
        #[serde(default = "default_gap")]
        gap: f32,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    HStack {
        #[serde(default = "default_gap")]
        gap: f32,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    Card {
        title: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    Split {
        left: Box<UiNode>,
        right: Box<UiNode>,
    },
    Label {
        text: String,
        #[serde(default)]
        muted: bool,
    },
    Badge {
        text: String,
        #[serde(default)]
        variant: BadgeVariant,
    },
    Markdown {
        content: String,
    },
    CodeBlock {
        language: String,
        code: String,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Button {
        id: String,
        label: String,
        #[serde(default)]
        primary: bool,
        action: String,
        #[serde(default)]
        payload: Option<String>,
    },
    Input {
        key: String,
        label: String,
        #[serde(default)]
        placeholder: String,
        #[serde(default)]
        value: String,
    },
    Select {
        key: String,
        label: String,
        options: Vec<SelectOption>,
        #[serde(default)]
        value: String,
    },
    Switch {
        key: String,
        label: String,
        #[serde(default)]
        checked: bool,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BadgeVariant {
    #[default]
    Default,
    Success,
    Warning,
    Danger,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelectOption {
    pub label: String,
    pub value: String,
}

fn default_gap() -> f32 {
    8.0
}

/// 插件面板注册元信息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginPanelMeta {
    pub plugin_id: String,
    pub panel_id: String,
    pub title: String,
}

/// 插件动作执行结果（返回宿主可执行的轻量副作用）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PluginActionResult {
    #[serde(default)]
    pub notice: Option<String>,
    #[serde(default)]
    pub send_to_terminal: Option<(String, String)>,
    #[serde(default)]
    pub broadcast: Option<String>,
    #[serde(default)]
    pub form_patch: HashMap<String, String>,
}

/// 传递给插件 render(ctx) 的工作区只读上下文
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PluginRenderContext {
    pub workspace_name: String,
    pub workspace_kind: String,
    pub effective_dir: String,
    pub mounted_repos: Vec<String>,
    pub peers: Vec<String>,
    pub form_state: HashMap<String, String>,
}
