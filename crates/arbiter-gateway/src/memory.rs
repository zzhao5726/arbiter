use std::io;
use std::path::Path;

use arbiter_library::LibraryLayout;
use arbiter_library::memory::{
    DEFAULT_DIGEST_BUDGET, MemoryAudience, MemoryKind, MemoryOwner, MemoryOwnerClaims, MemoryPatch,
    MemoryScope, MemorySearch, MemoryStore, NewMemory,
};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::{Scope, TokenPrincipal};

pub fn memory_tools() -> Vec<Value> {
    [
        ("memory_search", "检索主体可读的记忆", json!({
            "query":{"type":"string"},"scope":{"enum":["all","global","project","agent"]},
            "project":{"type":"string"},"kind":{"type":"string"},
            "tags":{"type":"array","items":{"type":"string"}},"limit":{"type":"integer","minimum":1,"maximum":50}
        }), &[][..]),
        ("memory_save", "保存或更新记忆", json!({
            "id":{"type":"string","format":"uuid"},"kind":{"type":"string"},"content":{"type":"string"},
            "title":{"type":"string"},"tags":{"type":"array","items":{"type":"string"}},
            "scope":{"enum":["global","project","agent"]},"project_key":{"type":"string"},"agent_id":{"type":"string"}
        }), &[][..]),
        ("memory_forget", "软删除一条记忆", json!({"id":{"type":"string","format":"uuid"},"reason":{"type":"string"}}), &["id"][..]),
        ("memory_context", "编译当前会话记忆摘要", json!({
            "project":{"type":"string"},"agent":{"type":"string"},
            "budget_chars":{"type":"integer","minimum":1,"maximum":8000}
        }), &[][..]),
    ]
    .into_iter()
    .map(|(name, description, properties, required)| {
        let mut tool = json!({
            "name": name, "description": description,
            "inputSchema": {"type":"object","properties":properties,"required":required}
        });
        if name == "memory_search" {
            tool["_meta"] = json!({"alwaysLoad":true});
        }
        tool
    })
    .collect()
}

pub fn call_memory_tool(
    home: &Path,
    principal: &TokenPrincipal,
    name: &str,
    args: Value,
) -> io::Result<Value> {
    if !principal.scopes.contains(&Scope::Memory) {
        return Err(denied());
    }
    let args = args.as_object().ok_or_else(|| invalid("参数必须为对象"))?;
    let audience = MemoryAudience {
        project_key: principal.bound_project.as_deref(),
        agent_id: principal.bound_agent.as_deref(),
    };
    let project = binding(args, "project_key", "project")?;
    let agent = binding(args, "agent_id", "agent")?;
    let scope =
        if name == "memory_search" && args.get("scope").and_then(Value::as_str) == Some("all") {
            None
        } else {
            field::<MemoryScope>(args, "scope")?
        };
    let store = MemoryStore::new(LibraryLayout::new(home.join("library")));
    let authorize = |owner: &MemoryOwner| authorize_memory_target(principal, owner);

    match name {
        "memory_search" | "memory_context" => {
            if project.is_some_and(|value| value != audience.project_key)
                || agent.is_some_and(|value| value != audience.agent_id)
            {
                return Err(denied());
            }
            if name == "memory_context" {
                let budget = field::<usize>(args, "budget_chars")?.unwrap_or(DEFAULT_DIGEST_BUDGET);
                let digest = store.compile_memory_digest(audience, budget.min(8000))?;
                return Ok(json!(digest));
            }
            let query = field::<String>(args, "query")?.unwrap_or_default();
            let limit = field::<usize>(args, "limit")?.unwrap_or(10).min(50);
            let kind = field::<MemoryKind>(args, "kind")?;
            let tags = field::<Vec<String>>(args, "tags")?.unwrap_or_default();
            let result = store.search(
                audience,
                &MemorySearch {
                    query,
                    scope,
                    kind,
                    tags,
                    limit,
                },
            )?;
            Ok(json!(result))
        }
        "memory_save" => {
            let id = field::<Uuid>(args, "id")?;
            let content = field::<String>(args, "content")?;
            let kind = field::<MemoryKind>(args, "kind")?;
            let title = field::<String>(args, "title")?;
            let tags = field::<Vec<String>>(args, "tags")?;
            let record = if let Some(id) = id {
                let patch = MemoryPatch {
                    content,
                    kind,
                    title,
                    tags,
                };
                let claims = MemoryOwnerClaims {
                    scope,
                    project_key: project,
                    agent_id: agent,
                };
                store.update_authorized(id, patch, claims, authorize)?
            } else {
                let kind = kind.ok_or_else(|| invalid("新建记忆需要 kind"))?;
                let content = content.ok_or_else(|| invalid("新建记忆需要 content"))?;
                let mut owner =
                    MemoryOwner::for_scope(scope.unwrap_or_else(|| kind.default_scope()), audience);
                if let Some(project) = project {
                    owner.project_key = project.map(str::to_owned);
                }
                if let Some(agent) = agent {
                    owner.agent_id = agent.map(str::to_owned);
                }
                store.create_authorized(
                    NewMemory {
                        kind,
                        content,
                        title,
                        tags: tags.unwrap_or_default(),
                        owner,
                    },
                    authorize,
                )?
            };
            Ok(
                json!({"id":record.metadata.id,"scope":record.metadata.scope,"path":record.path,"created":id.is_none()}),
            )
        }
        "memory_forget" => {
            let id = field::<Uuid>(args, "id")?.ok_or_else(|| invalid("需要 id"))?;
            let reason = field::<String>(args, "reason")?;
            let deleted_at = store.forget_authorized(id, reason, |owner| {
                authorize(owner)
                    && scope.is_none_or(|value| value == owner.scope)
                    && project.is_none_or(|value| value == owner.project_key.as_deref())
                    && agent.is_none_or(|value| value == owner.agent_id.as_deref())
            })?;
            Ok(json!({"id":id,"deleted_at":deleted_at}))
        }
        _ => Err(invalid("未知记忆工具")),
    }
}

fn authorize_memory_target(principal: &TokenPrincipal, owner: &MemoryOwner) -> bool {
    let project_matches = owner
        .project_key
        .as_ref()
        .is_none_or(|project| principal.bound_project.as_ref() == Some(project));
    let agent_matches = owner
        .agent_id
        .as_ref()
        .is_none_or(|agent| principal.bound_agent.as_ref() == Some(agent));
    project_matches
        && agent_matches
        && match owner.scope {
            MemoryScope::Global => {
                principal.allow_memory_global_write && owner.project_key.is_none()
            }
            MemoryScope::Project => {
                owner.project_key.is_some() && owner.agent_id == principal.bound_agent
            }
            MemoryScope::Agent => {
                owner.agent_id.is_some() && owner.project_key == principal.bound_project
            }
        }
}

fn field<T: serde::de::DeserializeOwned>(
    args: &Map<String, Value>,
    key: &str,
) -> io::Result<Option<T>> {
    args.get(key)
        .map(|value| {
            serde_json::from_value(value.clone()).map_err(|_| invalid(format!("无效字段 {key}")))
        })
        .transpose()
}

fn binding<'a>(
    args: &'a Map<String, Value>,
    key: &str,
    alias: &str,
) -> io::Result<Option<Option<&'a str>>> {
    let value = match (args.get(key), args.get(alias)) {
        (Some(a), Some(b)) if a != b => return Err(denied()),
        (Some(value), _) | (_, Some(value)) => value,
        _ => return Ok(None),
    };
    if value.is_null() {
        return Ok(Some(None));
    }
    Ok(Some(Some(
        value
            .as_str()
            .ok_or_else(|| invalid(format!("无效字段 {key}")))?,
    )))
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn denied() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "记忆作用域或归属未授权")
}
