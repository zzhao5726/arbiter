use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use mlua::{Function, LuaSerdeExt, Table, Value as LuaValue};
use serde_json::Value;

use crate::GatewayConfig;

const HOOK_TIMEOUT: Duration = Duration::from_millis(50);
const SCRIPT_LIMIT: u64 = 128 * 1024;

#[derive(Default)]
pub(crate) struct Middleware {
    scripts: Vec<(usize, String)>,
}

impl Middleware {
    pub fn load(home: &Path, config: &GatewayConfig) -> Result<Self> {
        let mut scripts = Vec::new();
        for (index, name) in config.middleware.iter().enumerate() {
            let name = middleware_path(home, name)?;
            let mut source = String::new();
            std::fs::File::open(&name)?
                .take(SCRIPT_LIMIT + 1)
                .read_to_string(&mut source)
                .with_context(|| format!("读取网关中间件 {}", name.display()))?;
            ensure!(
                source.len() as u64 <= SCRIPT_LIMIT,
                "网关中间件脚本超过 128 KiB"
            );
            scripts.push((index, source));
        }
        Ok(Self { scripts })
    }

    pub fn is_empty(&self) -> bool {
        self.scripts.is_empty()
    }

    pub async fn apply(&self, hook: &'static str, input: Value) -> Value {
        let mut value = input;
        for (index, script) in &self.scripts {
            match run_hook(script, hook, &value).await {
                Ok(Some(updated)) => value = updated,
                Ok(None) => {}
                Err(_) => eprintln!(
                    "arbiter-gateway: middleware hook {hook} failed (script index {index})"
                ),
            }
        }
        value
    }
}

fn middleware_path(home: &Path, name: &Path) -> Result<PathBuf> {
    let root = home.join("gateway/middlewares").canonicalize()?;
    let path = root.join(name).canonicalize()?;
    ensure!(
        path.starts_with(root)
            && path.extension().is_some_and(|ext| ext == "luau")
            && path.is_file(),
        "中间件必须是 gateway/middlewares 下的 .luau 文件"
    );
    Ok(path)
}

async fn run_hook(source: &str, hook: &str, input: &Value) -> Result<Option<Value>> {
    let deadline = Instant::now() + HOOK_TIMEOUT;
    tokio::time::timeout_at(deadline.into(), async {
        let lua = crate::luau::new_sandbox(deadline, 8 * 1024 * 1024)?;
        let top: Option<Table> = lua.load(source).eval_async().await?;
        let function = match top {
            Some(table) => table.get::<Option<Function>>(hook)?,
            None => lua.globals().get::<Option<Function>>(hook)?,
        };
        let Some(function) = function else {
            return Ok::<_, mlua::Error>(None);
        };
        let result: LuaValue = function.call_async(lua.to_value(input)?).await?;
        if result.is_nil() {
            return Ok(None);
        }
        let result = lua.from_value(result)?;
        Ok(Some(result))
    })
    .await
    .context("Luau 中间件钩子超时")?
    .map_err(Into::into)
}
