pub mod lsp_bridge;
pub mod maven_pom;
pub mod model;
pub mod overlay;
pub mod parser;

pub use lsp_bridge::{
    DetectedJdk, DetectedJdtls, JavaLspConfig, JavaLspEnvStatus, LspLocationHit, SharedLsp,
    SingleActiveLsp, char_col_1based_to_utf16_col, default_lsp_command_for_path,
    load_java_lsp_config, path_to_uri_string, probe_java_lsp_env, resolve_jdk21_install_cmd,
    resolve_jdtls_install_cmd, resolve_jdtls_uninstall_cmd, resolve_jdtls_upgrade_cmd,
    save_java_lsp_config, uri_string_to_path, utf16_col_0based_to_char_col_1based,
    validate_jdk_home, validate_jdtls_bin,
};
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
