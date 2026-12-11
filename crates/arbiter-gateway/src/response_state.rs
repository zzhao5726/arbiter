use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};
use arbiter_workspace::atomic_write_bytes;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::TokenPrincipal;
use crate::fs::{is_not_found, read_private};
use crate::protocol::{Block, Protocol, Turn};
use crate::upstream::{StickyHint, UpstreamNode};

const MAX_RECORDS: usize = 500;
const TTL_SECONDS: u64 = 24 * 60 * 60;
const MAX_FILE: usize = 32 * 1024 * 1024;
const MAX_RECORD: usize = 4 * 1024 * 1024;
const PREFIX: &str = "resp_arb_";

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct Owner {
    principal_id: String,
    bound_agent: Option<String>,
    bound_project: Option<String>,
}

impl From<&TokenPrincipal> for Owner {
    fn from(principal: &TokenPrincipal) -> Self {
        Self {
            principal_id: principal.principal_id.clone(),
            bound_agent: principal.bound_agent.clone(),
            bound_project: principal.bound_project.clone(),
        }
    }
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct Origin {
    upstream_provider_id: String,
    sticky_node_id: String,
    account_namespace: String,
    model: String,
    protocol: Protocol,
}

impl From<&UpstreamNode> for Origin {
    fn from(node: &UpstreamNode) -> Self {
        Self {
            upstream_provider_id: node.provider_id.clone(),
            sticky_node_id: node.node_id.clone(),
            account_namespace: node.account_namespace.clone(),
            model: node.model.clone(),
            protocol: node.protocol,
        }
    }
}

impl Origin {
    pub fn hint(&self) -> StickyHint<'_> {
        StickyHint {
            provider_id: &self.upstream_provider_id,
            node_id: &self.sticky_node_id,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct ResponseRecord {
    pub gateway_response_id: String,
    pub upstream_response_id: Option<String>,
    pub origin: Origin,
    pub owner: Owner,
    pub canonical_history: Vec<HistoricalTurn>,
    pub created_at: u64,
    /// `store:false` keeps a short-lived in-process continuation, never writes its history to disk.
    pub durable: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct HistoricalTurn {
    turn: Turn,
    /// Signed/encrypted blocks are only useful on their original account and node.
    native_origin: Option<Origin>,
}

impl HistoricalTurn {
    pub fn new(turn: Turn, origin: &Origin) -> Self {
        let native_origin = turn
            .blocks
            .iter()
            .any(Block::has_native)
            .then(|| origin.clone());
        Self {
            turn,
            native_origin,
        }
    }

    pub fn for_origin(&self, origin: &Origin) -> Turn {
        let mut turn = self.turn.clone();
        if self
            .native_origin
            .as_ref()
            .is_some_and(|native| native != origin)
        {
            for block in &mut turn.blocks {
                block.clear_native();
            }
        }
        turn
    }
}

impl ResponseRecord {
    pub fn native_previous(&self, node: &UpstreamNode, origin: &Origin) -> Option<&str> {
        (node.protocol == Protocol::Responses
            && node.can_resume_responses
            && &self.origin == origin)
            .then_some(self.upstream_response_id.as_deref())
            .flatten()
    }
}

#[derive(Clone)]
struct Entry {
    record: Arc<ResponseRecord>,
    encoded_len: usize,
}

impl Entry {
    fn new(record: ResponseRecord) -> Result<Self> {
        let encoded_len = serde_json::to_vec(&record)?.len();
        ensure!(
            encoded_len <= MAX_RECORD,
            "Responses history exceeds the continuation limit"
        );
        Ok(Self {
            record: Arc::new(record),
            encoded_len,
        })
    }

    fn live(&self, now: u64) -> bool {
        self.record.created_at <= now && now - self.record.created_at < TTL_SECONDS
    }
}

pub(crate) struct ResponseStateStore {
    path: PathBuf,
    // Oldest access first, newest last. Run lock from 8.1 excludes other writers for this Home.
    entries: Mutex<VecDeque<Entry>>,
}

impl ResponseStateStore {
    pub fn open(dir: &Path) -> Result<Self> {
        let path = dir.join("responses-state.json");
        let mut entries = VecDeque::new();
        match read_private(&path, MAX_FILE as u64) {
            Ok(bytes) => {
                let records: Vec<ResponseRecord> = serde_json::from_slice(&bytes).map_err(|e| {
                    anyhow::anyhow!(
                        "invalid responses-state.json at {}:{}",
                        e.line(),
                        e.column()
                    )
                })?;
                ensure!(
                    records.len() <= MAX_RECORDS,
                    "too many persisted Responses records"
                );
                let time = now();
                let count = records.len();
                for record in records {
                    ensure!(
                        record.durable && valid_id(&record.gateway_response_id),
                        "invalid persisted Responses record"
                    );
                    let entry = Entry::new(record)?;
                    if entry.live(time) {
                        entries.push_back(entry);
                    }
                }
                if count != entries.len() {
                    save(&path, &entries)?;
                }
            }
            Err(err) if is_not_found(&err) => (),
            Err(err) => return Err(err),
        }
        Ok(Self {
            path,
            entries: Mutex::new(entries),
        })
    }

    pub async fn lookup(
        self: &Arc<Self>,
        id: &str,
        owner: &Owner,
    ) -> Result<Option<Arc<ResponseRecord>>> {
        if !valid_id(id) {
            return Ok(None);
        }
        let store = Arc::clone(self);
        let (id, owner) = (id.to_owned(), owner.clone());
        tokio::task::spawn_blocking(move || store.lookup_owned(&id, &owner)).await?
    }

    fn lookup_owned(&self, id: &str, owner: &Owner) -> Result<Option<Arc<ResponseRecord>>> {
        let mut entries = self
            .entries
            .lock()
            .map_err(|_| anyhow::anyhow!("Responses state lock poisoned"))?;
        let time = now();
        let Some(index) = entries.iter().position(|entry| {
            entry.live(time)
                && entry.record.gateway_response_id == id
                && &entry.record.owner == owner
        }) else {
            return Ok(None);
        };
        let entry = entries
            .remove(index)
            .context("invalid Responses LRU index")?;
        let record = Arc::clone(&entry.record);
        entries.push_back(entry);
        Ok(Some(record))
    }

    pub async fn insert(self: &Arc<Self>, record: ResponseRecord) -> Result<()> {
        let store = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let entry = Entry::new(record)?;
            let mut current = store
                .entries
                .lock()
                .map_err(|_| anyhow::anyhow!("Responses state lock poisoned"))?;
            let time = now();
            let mut next: VecDeque<_> = current.iter().filter(|e| e.live(time)).cloned().collect();
            next.push_back(entry);
            let mut bytes: usize = 2 + next.iter().map(|e| e.encoded_len + 1).sum::<usize>();
            while next.len() > MAX_RECORDS || bytes > MAX_FILE {
                if let Some(entry) = next.pop_front() {
                    bytes -= entry.encoded_len + 1;
                }
            }
            // Compare durable membership/order; volatile-only conversations need no state file.
            if !current
                .iter()
                .filter(|e| e.record.durable)
                .map(|e| &e.record.gateway_response_id)
                .eq(next
                    .iter()
                    .filter(|e| e.record.durable)
                    .map(|e| &e.record.gateway_response_id))
            {
                save(&store.path, &next)?;
            }
            *current = next;
            Ok(())
        })
        .await?
    }
}

fn save(path: &Path, entries: &VecDeque<Entry>) -> Result<()> {
    let durable: Vec<_> = entries
        .iter()
        .filter(|e| e.record.durable)
        .map(|e| e.record.as_ref())
        .collect();
    atomic_write_bytes(path, &serde_json::to_vec(&durable)?, true)
        .context("persist Responses state")
}

fn valid_id(id: &str) -> bool {
    id.strip_prefix(PREFIX)
        .is_some_and(|id| id.len() == 32 && Uuid::try_parse(id).is_ok())
}
