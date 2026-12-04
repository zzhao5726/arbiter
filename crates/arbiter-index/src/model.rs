use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

pub const INDEX_SCHEMA_VERSION: u32 = 2;
pub const NO_STR: u32 = u32::MAX;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StringPool {
    pub strings: Vec<String>,
    #[serde(skip)]
    map: HashMap<String, u32>,
}

impl StringPool {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn intern(&mut self, s: &str) -> u32 {
        if s.is_empty() {
            return NO_STR;
        }
        if let Some(&id) = self.map.get(s) {
            return id;
        }
        if self.map.is_empty() && !self.strings.is_empty() {
            self.rebuild_map();
            if let Some(&id) = self.map.get(s) {
                return id;
            }
        }
        let id = self.strings.len() as u32;
        if id == NO_STR {
            return NO_STR;
        }
        let owned = s.to_string();
        self.strings.push(owned.clone());
        self.map.insert(owned, id);
        id
    }

    pub fn lookup(&self, s: &str) -> Option<u32> {
        if s.is_empty() {
            return None;
        }
        if !self.map.is_empty() {
            return self.map.get(s).copied();
        }
        self.strings
            .iter()
            .position(|existing| existing == s)
            .map(|idx| idx as u32)
    }

    pub fn get(&self, id: u32) -> &str {
        if id == NO_STR {
            return "";
        }
        self.strings
            .get(id as usize)
            .map(String::as_str)
            .unwrap_or("")
    }

    pub fn get_opt(&self, id: u32) -> Option<String> {
        let s = self.get(id);
        if s.is_empty() {
            None
        } else {
            Some(s.to_string())
        }
    }

    pub fn rebuild_map(&mut self) {
        self.map.clear();
        self.map.reserve(self.strings.len());
        for (idx, s) in self.strings.iter().enumerate() {
            self.map.insert(s.clone(), idx as u32);
        }
    }

    pub fn len(&self) -> usize {
        self.strings.len()
    }

    pub fn is_empty(&self) -> bool {
        self.strings.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SymbolKind {
    Class,
    Struct,
    Interface,
    Trait,
    Enum,
    EnumVariant,
    Function,
    Method,
    Field,
    Constant,
    Module,
    TypeAlias,
    Property,
    Macro,
}

impl SymbolKind {
    pub fn is_type_container(self) -> bool {
        matches!(
            self,
            Self::Class | Self::Struct | Self::Interface | Self::Trait | Self::Enum | Self::TypeAlias
        )
    }

    pub fn is_abstract_contract(self) -> bool {
        matches!(self, Self::Interface | Self::Trait)
    }

    pub fn is_callable(self) -> bool {
        matches!(self, Self::Function | Self::Method)
    }

    pub fn badge_label(self) -> &'static str {
        match self {
            Self::Class => "class",
            Self::Struct => "struct",
            Self::Interface => "interface",
            Self::Trait => "trait",
            Self::Enum => "enum",
            Self::EnumVariant => "variant",
            Self::Function => "fn",
            Self::Method => "method",
            Self::Field => "field",
            Self::Constant => "const",
            Self::Module => "mod",
            Self::TypeAlias => "type",
            Self::Property => "prop",
            Self::Macro => "macro",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RefKind {
    Definition,
    Implementation,
    Inheritance,
    Call,
    TypeRef,
    Usage,
    Import,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum MatchConfidence {
    Low = 1,
    Medium = 2,
    High = 3,
    Exact = 4,
}

impl MatchConfidence {
    pub fn label(self) -> &'static str {
        match self {
            Self::Exact => "精确",
            Self::High => "高置信",
            Self::Medium => "候选",
            Self::Low => "同名猜想",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ImportKind {
    Direct,
    Wildcard,
    Alias,
    ModuleNamespace,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactImport {
    pub imported_name: u32,
    pub alias: u32,
    pub module_path: u32,
    pub kind: ImportKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactHierarchyEdge {
    pub sub_type: u32,
    pub super_type: u32,
    pub file_id: u32,
    pub sub_line: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactSymbolDef {
    pub name: u32,
    pub qualified_name: u32,
    pub kind: SymbolKind,
    pub file_id: u32,
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub parent_name: u32,
    pub package_ns: u32,
    pub signature: u32,
    pub return_or_type: u32,
    pub repo_id: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolDef {
    pub name: String,
    pub qualified_name: String,
    pub kind: SymbolKind,
    pub file: PathBuf,
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub parent_name: Option<String>,
    pub package_ns: Option<String>,
    pub signature: Option<String>,
    pub return_or_type: Option<String>,
    pub repo_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolRef {
    pub name: String,
    pub ref_kind: RefKind,
    pub file: PathBuf,
    pub line: u32,
    pub col: u32,
    pub enclosing_symbol: Option<String>,
    pub line_preview: String,
    pub repo_id: String,
    pub confidence: MatchConfidence,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReferenceQueryResult {
    pub symbol: String,
    pub target_qualified_name: Option<String>,
    pub total_files_scanned: usize,
    #[serde(default)]
    pub scoped_definitions_count: usize,
    pub definitions: Vec<SymbolDef>,
    pub references: Vec<SymbolRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexedFile {
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub repo_id: String,
    pub lang: String,
    pub package_ns: Option<String>,
    pub mtime_secs: u64,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedImport {
    pub imported_name: String,
    pub alias: Option<String>,
    pub module_path: String,
    pub kind: ImportKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileImportMeta {
    pub package_ns: Option<String>,
    pub imports: Vec<ParsedImport>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedHierarchyEdge {
    pub sub_type: String,
    pub super_type: String,
    pub sub_line: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedDef {
    pub name: String,
    pub qualified_name: String,
    pub kind: SymbolKind,
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub parent_name: Option<String>,
    pub signature: Option<String>,
    pub return_or_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedFileSkeleton {
    pub lang: String,
    pub package_ns: Option<String>,
    pub defs: Vec<ParsedDef>,
    pub imports: Vec<ParsedImport>,
    pub hierarchy_edges: Vec<ParsedHierarchyEdge>,
}

#[derive(Debug, Clone)]
pub struct ParsedRef {
    pub name: String,
    pub ref_kind: RefKind,
    pub line: u32,
    pub col: u32,
    pub receiver_type: Option<String>,
    pub enclosing_symbol: Option<String>,
    pub line_preview: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavCursorKind {
    Identifier,
    QualifiedMember,
    MethodCall,
    TypeRef,
    ImportPath,
    SuperOrInterface,
    DeclarationName,
    NonNavigable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavAction {
    Definition,
    Implementation,
    Super,
    TypeDefinition,
    Usages,
}

#[derive(Debug, Clone)]
pub struct NavContext {
    pub cursor_kind: NavCursorKind,
    pub token: String,
    pub receiver_expr: Option<String>,
    pub receiver_type_hint: Option<String>,
    pub symbol_type_hint: Option<String>,
    pub qualifier_prefix: Option<String>,
    pub resolved_import_module: Option<String>,
    pub local_def_pos: Option<(u32, u32)>,
    pub enclosing_type: Option<String>,
    pub enclosing_callable: Option<String>,
    pub at_declaration_def: Option<SymbolDef>,
    pub expected_arity: Option<usize>,
    pub token_range: (u32, u32, u32, u32),
}

#[derive(Debug, Clone)]
pub struct NavCandidate {
    pub def: SymbolDef,
    pub confidence: MatchConfidence,
    pub score: i32,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub enum NavResolution {
    Jump(NavCandidate),
    Choose(Vec<NavCandidate>),
    TriggerUsages {
        symbol: String,
        line: u32,
        col: u32,
    },
    NotFound {
        reason: String,
    },
}

#[derive(Debug, Clone)]
pub struct FileOutlineItem {
    pub name: String,
    pub kind: SymbolKind,
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub parent_name: Option<String>,
    pub signature: Option<String>,
    pub depth: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HierarchyMarkKind {
    ImplementsInterface,
    OverridesSuper,
    HasImplementations,
    HasSubclasses,
}

impl HierarchyMarkKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::ImplementsInterface => "实现接口",
            Self::OverridesSuper => "覆写父类",
            Self::HasImplementations => "存在实现类",
            Self::HasSubclasses => "存在子类/扩展",
        }
    }
}

#[derive(Debug, Clone)]
pub struct HierarchyGutterMark {
    pub line: u32,
    pub kind: HierarchyMarkKind,
    pub symbol_name: String,
    pub target_action: NavAction,
    pub related_names: Vec<String>,
}
