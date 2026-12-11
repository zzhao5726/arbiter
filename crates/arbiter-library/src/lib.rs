//! 资源库目录、受管追踪、读取者重判及原生格式同步（design.md §4.4.1）。

pub mod adapters;
pub mod agents;
pub mod applied;
pub mod assets;
pub mod backup;
mod document;
pub mod layout;
pub mod mcp;
pub mod memory;
pub mod rtk;
pub mod scope;
pub mod skills;
pub mod sync;

pub use adapters::{ConfigFormat, NativeAdapter, config_key, json_array_member};
pub use agents::{
    AgentCapabilities, ConfigAsset, ConfigTarget, config_target, rule_routes, skill_root,
};
pub use applied::{
    AppliedEntry, AppliedItem, AppliedManifest, AppliedScope, ConflictDecision, ConflictItem,
    ConflictKind, ManagedKind, file_sha256, normalize_target_path, sha256_hex, unix_now,
};
pub use backup::{Snapshot, snapshot_files, timestamp_dir_name};
pub use layout::{LibraryLayout, normalize_path, physical_path, user_home};
pub use scope::{
    AgentReadSpec, ConflictResolution, FallbackCondition, HostInstalledOrDetectedReaders, PathCtx,
    PathPattern, SharedTargetScopeConflict, WritePrecheck, builtin_agent_read_specs,
    effective_readers, precheck_write,
};
pub use sync::{
    ConflictChoice, DesiredItem, NativePlacement, Placement, PreparedPatch, RouteLink,
    ScopeConflict, SessionInjection, SyncAction, SyncEngine, SyncReport, SyncRequest, SyncScope,
    TargetAdapter, TargetState, Withdrawal, WriteRoute,
};

pub use arbiter_workspace as workspace;
