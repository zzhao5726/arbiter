pub mod lsp_bridge;
pub mod lsp_client;
pub mod lsp_installer;
pub mod lsp_manager;
pub mod lsp_registry;
pub mod lsp_uri;
pub mod maven_pom;
pub mod model;
pub mod overlay;
pub mod parser;

pub use lsp_bridge::{
    DetectedJdk, DetectedJdtls, JavaLspConfig, JavaLspEnvStatus, SharedLsp, SingleActiveLsp,
    default_lsp_command_for_path, detect_installed_jdks, detect_installed_jdtls,
    java_ee_name_for_major, load_java_lsp_config, normalize_jdk_home, normalize_jdtls_bin,
    parse_java_major_version, parse_jdk_release_file, probe_java_lsp_env,
    resolve_jdk21_install_cmd, resolve_jdtls_install_cmd, resolve_jdtls_uninstall_cmd,
    resolve_jdtls_upgrade_cmd, save_java_lsp_config, validate_jdk_home, validate_jdtls_bin,
};
pub use lsp_client::{
    AsyncLspClient, DocumentSymbolNode, LspKey, LspPhase, LspServerCapabilities,
    LspStatusSnapshot, WorkspaceSymbolHit,
};
pub use lsp_installer::{
    LspVersionStatus, load_cached_lsp_version_statuses, lsp_node_managed_dir,
    probe_and_check_lsp_updates, probe_and_check_single_lsp_update,
    save_cached_lsp_version_statuses,
};
pub use lsp_installer::*;
pub use lsp_manager::{LspManager, LspPoolEntrySummary, SharedLspManager};
pub use lsp_registry::{
    probe_single_lsp_language, resolve_executable_with_prefix, set_extra_search_paths,
};
pub use lsp_registry::*;
pub use lsp_uri::*;
pub use maven_pom::{
    extract_maven_pom_outline, hover_maven_pom, is_maven_pom, resolve_maven_pom_definition,
    resolve_maven_pom_super,
};
pub use model::{
    CompactHierarchyEdge, CompactImport, CompactSymbolDef, FileImportMeta, FileOutlineItem,
    HierarchyGutterMark, HierarchyMarkKind, INDEX_SCHEMA_VERSION, ImportKind, IndexedFile,
    MatchConfidence, NO_STR, NavAction, NavCandidate, NavContext, NavCursorKind, NavResolution,
    ParsedDef, ParsedFileSkeleton, ParsedHierarchyEdge, ParsedImport, ParsedRef, RefKind,
    ReferenceQueryResult, StringPool, SymbolDef, SymbolKind, SymbolRef,
};
pub use overlay::{
    CompactFileEntry, ProjectBaseIndex, SymbolStore, WorkspaceIndexView, WorktreeOverlayIndex,
    compute_overlay_fingerprint, compute_project_fingerprint, load_cached_base_index,
    load_cached_overlay_index, save_cached_base_index, save_cached_overlay_index,
};
pub use parser::{
    SupportedLang, analyze_cursor_context, extract_file_outline, extract_vue_script_preserving_lines,
    parse_file_skeleton, scan_file_refs, strip_type_arguments,
};
