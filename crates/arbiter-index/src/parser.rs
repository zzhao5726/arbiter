use crate::model::{
    FileOutlineItem, ImportKind, NavContext, NavCursorKind, ParsedDef, ParsedFileSkeleton,
    ParsedHierarchyEdge, ParsedImport, ParsedRef, RefKind, SymbolDef, SymbolKind,
};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use tree_sitter::{Node, Parser, Point};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportedLang {
    Java,
    TypeScript,
    Tsx,
    JavaScript,
    Rust,
    Python,
}

impl SupportedLang {
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())?;
        match ext.as_str() {
            "java" => Some(Self::Java),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" | "jsx" => Some(Self::Tsx),
            "js" | "mjs" | "cjs" => Some(Self::JavaScript),
            "vue" => Some(Self::TypeScript),
            "rs" => Some(Self::Rust),
            "py" | "pyi" => Some(Self::Python),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Java => "java",
            Self::TypeScript => "typescript",
            Self::Tsx => "tsx",
            Self::JavaScript => "javascript",
            Self::Rust => "rust",
            Self::Python => "python",
        }
    }

    fn ts_language(self) -> tree_sitter::Language {
        match self {
            Self::Java => tree_sitter_java::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
        }
    }
}

pub fn extract_vue_script_preserving_lines(content: &str) -> (String, SupportedLang) {
    let lower = content.to_ascii_lowercase();
    let mut lang = SupportedLang::TypeScript;
    let mut out = String::with_capacity(content.len());
    let bytes = content.as_bytes();
    let mut cursor = 0usize;

    while cursor < content.len() {
        let Some(rel_start) = lower[cursor..].find("<script") else {
            for &b in &bytes[cursor..] {
                out.push(if b == b'\n' { '\n' } else { ' ' });
            }
            break;
        };
        let tag_start = cursor + rel_start;
        for &b in &bytes[cursor..tag_start] {
            out.push(if b == b'\n' { '\n' } else { ' ' });
        }
        let Some(rel_gt) = content[tag_start..].find('>') else {
            for &b in &bytes[tag_start..] {
                out.push(if b == b'\n' { '\n' } else { ' ' });
            }
            break;
        };
        let tag_end = tag_start + rel_gt + 1;
        let open_tag = &lower[tag_start..tag_end];
        if open_tag.contains("tsx") || open_tag.contains("jsx") {
            lang = SupportedLang::Tsx;
        }
        for &b in &bytes[tag_start..tag_end] {
            out.push(if b == b'\n' { '\n' } else { ' ' });
        }
        if let Some(rel_close) = lower[tag_end..].find("</script>") {
            let close_start = tag_end + rel_close;
            out.push_str(&content[tag_end..close_start]);
            let close_end = close_start + "</script>".len();
            for &b in &bytes[close_start..close_end] {
                out.push(if b == b'\n' { '\n' } else { ' ' });
            }
            cursor = close_end;
        } else {
            out.push_str(&content[tag_end..]);
            break;
        }
    }
    (out, lang)
}

fn prepare_source_for_parse<'a>(path: &Path, content: &'a str) -> Option<(SupportedLang, std::borrow::Cow<'a, str>)> {
    let is_vue = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.eq_ignore_ascii_case("vue"))
        .unwrap_or(false);
    if is_vue {
        let (script, lang) = extract_vue_script_preserving_lines(content);
        return Some((lang, std::borrow::Cow::Owned(script)));
    }
    let lang = SupportedLang::from_path(path)?;
    Some((lang, std::borrow::Cow::Borrowed(content)))
}

fn parse_tree(lang: SupportedLang, source: &str) -> Option<tree_sitter::Tree> {
    let mut parser = Parser::new();
    parser.set_language(&lang.ts_language()).ok()?;
    parser.parse(source, None)
}

fn node_text<'a>(node: Node<'_>, src: &'a [u8]) -> &'a str {
    node.utf8_text(src).unwrap_or("")
}

fn compact_ws(s: &str, max_len: usize) -> String {
    let mut out = String::new();
    let mut prev_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_ws && !out.is_empty() {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
        if out.len() >= max_len {
            out.push_str("...");
            break;
        }
    }
    out.trim().to_string()
}

pub fn strip_type_arguments(raw: &str) -> String {
    let trimmed = raw.trim();
    let trimmed = trimmed
        .strip_prefix("Option<")
        .or_else(|| trimmed.strip_prefix("Result<"))
        .or_else(|| trimmed.strip_prefix("Arc<"))
        .or_else(|| trimmed.strip_prefix("Box<"))
        .or_else(|| trimmed.strip_prefix("Rc<"))
        .or_else(|| trimmed.strip_prefix("Optional<"))
        .or_else(|| trimmed.strip_prefix("Promise<"))
        .or_else(|| trimmed.strip_prefix("Ref<"))
        .unwrap_or(trimmed);
    let trimmed = trimmed
        .trim_end_matches('>')
        .trim_start_matches('&')
        .trim_start_matches("mut ")
        .trim();
    let base = trimmed
        .split('<')
        .next()
        .unwrap_or(trimmed)
        .split('[')
        .next()
        .unwrap_or(trimmed)
        .split('|')
        .next()
        .unwrap_or(trimmed)
        .trim();
    let last = base
        .rsplit("::")
        .next()
        .unwrap_or(base)
        .rsplit('.')
        .next()
        .unwrap_or(base)
        .trim();
    last.trim_end_matches('?').trim().to_string()
}

pub fn is_common_keyword(token: &str) -> bool {
    matches!(
        token,
        "if"
            | "else"
            | "for"
            | "while"
            | "loop"
            | "match"
            | "switch"
            | "case"
            | "default"
            | "break"
            | "continue"
            | "return"
            | "yield"
            | "throw"
            | "try"
            | "catch"
            | "finally"
            | "fn"
            | "def"
            | "function"
            | "class"
            | "struct"
            | "interface"
            | "trait"
            | "enum"
            | "impl"
            | "type"
            | "const"
            | "let"
            | "var"
            | "mut"
            | "pub"
            | "public"
            | "private"
            | "protected"
            | "static"
            | "final"
            | "abstract"
            | "override"
            | "async"
            | "await"
            | "import"
            | "export"
            | "from"
            | "as"
            | "use"
            | "mod"
            | "package"
            | "extends"
            | "implements"
            | "new"
            | "in"
            | "of"
            | "is"
            | "not"
            | "and"
            | "or"
            | "true"
            | "false"
            | "null"
            | "nil"
            | "None"
            | "True"
            | "False"
            | "undefined"
            | "void"
            | "self"
            | "this"
            | "super"
            | "Self"
            | "crate"
    )
}

pub fn parse_file_skeleton(rel_path: &Path, content: &str) -> Option<ParsedFileSkeleton> {
    let (lang, prepared) = prepare_source_for_parse(rel_path, content)?;
    let tree = parse_tree(lang, &prepared)?;
    let src = prepared.as_bytes();
    let root = tree.root_node();

    let mut skeleton = ParsedFileSkeleton {
        lang: lang.id().to_string(),
        package_ns: None,
        defs: Vec::new(),
        imports: Vec::new(),
        hierarchy_edges: Vec::new(),
    };

    let mut ctx = SkeletonCollector {
        lang,
        src,
        skeleton: &mut skeleton,
    };
    ctx.walk(root, &[]);
    Some(skeleton)
}

struct SkeletonCollector<'a> {
    lang: SupportedLang,
    src: &'a [u8],
    skeleton: &'a mut ParsedFileSkeleton,
}

impl<'a> SkeletonCollector<'a> {
    fn walk(&mut self, node: Node<'_>, scope_stack: &[String]) {
        let kind = node.kind();

        match self.lang {
            SupportedLang::Java => {
                if kind == "package_declaration" {
                    let raw = node_text(node, self.src)
                        .trim()
                        .trim_start_matches("package")
                        .trim_end_matches(';')
                        .trim()
                        .to_string();
                    if !raw.is_empty() {
                        self.skeleton.package_ns = Some(raw);
                    }
                    return;
                }
                if kind == "import_declaration" {
                    self.parse_java_import(node);
                    return;
                }
            }
            SupportedLang::TypeScript | SupportedLang::Tsx | SupportedLang::JavaScript => {
                if kind == "import_statement" {
                    self.parse_ts_import(node);
                    return;
                }
                if kind == "lexical_declaration" || kind == "variable_declaration" {
                    if self.try_parse_js_require_import(node) {
                        // Also still allow constants/functions in same decl
                    }
                }
            }
            SupportedLang::Rust => {
                if kind == "use_declaration" {
                    self.parse_rust_use(node);
                    return;
                }
            }
            SupportedLang::Python => {
                if kind == "import_statement" || kind == "import_from_statement" {
                    self.parse_python_import(node);
                    return;
                }
            }
        }

        if let Some((def, next_scope_name)) = self.try_extract_def(node, scope_stack) {
            let line = def.line;
            let def_kind = def.kind;
            let def_name = def.name.clone();
            self.skeleton.defs.push(def);

            if matches!(
                def_kind,
                SymbolKind::Class | SymbolKind::Interface | SymbolKind::Trait | SymbolKind::Enum
            ) {
                self.extract_hierarchy_for_type(node, &def_name, line);
            }

            if let Some(scope_name) = next_scope_name {
                let mut child_scope = scope_stack.to_vec();
                child_scope.push(scope_name);
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.walk(child, &child_scope);
                }
                return;
            }
        } else if self.lang == SupportedLang::Rust && kind == "impl_item" {
            if let Some(impl_target) = self.extract_rust_impl_target_and_trait(node) {
                let mut child_scope = scope_stack.to_vec();
                child_scope.push(impl_target);
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    self.walk(child, &child_scope);
                }
                return;
            }
        } else if matches!(
            self.lang,
            SupportedLang::TypeScript | SupportedLang::Tsx | SupportedLang::JavaScript
        ) && matches!(kind, "lexical_declaration" | "variable_declaration")
        {
            self.extract_ts_variable_defs(node, scope_stack);
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.walk(child, scope_stack);
        }
    }

    fn qualified_with(&self, scope_stack: &[String], name: &str) -> String {
        let mut parts = Vec::new();
        if let Some(pkg) = &self.skeleton.package_ns {
            if !pkg.is_empty() {
                parts.push(pkg.as_str());
            }
        }
        for s in scope_stack {
            parts.push(s.as_str());
        }
        parts.push(name);
        parts.join(".")
    }

    fn try_extract_def(&self, node: Node<'_>, scope_stack: &[String]) -> Option<(ParsedDef, Option<String>)> {
        let kind = node.kind();
        let sym_kind = match self.lang {
            SupportedLang::Java => match kind {
                "class_declaration" | "record_declaration" => Some(SymbolKind::Class),
                "interface_declaration" | "annotation_type_declaration" => Some(SymbolKind::Interface),
                "enum_declaration" => Some(SymbolKind::Enum),
                "enum_constant" => Some(SymbolKind::EnumVariant),
                "method_declaration" | "constructor_declaration" => Some(SymbolKind::Method),
                "field_declaration" | "constant_declaration" => {
                    return self.extract_java_field_def(node, scope_stack);
                }
                _ => None,
            },
            SupportedLang::TypeScript | SupportedLang::Tsx | SupportedLang::JavaScript => match kind {
                "class_declaration" | "abstract_class_declaration" => Some(SymbolKind::Class),
                "interface_declaration" => Some(SymbolKind::Interface),
                "type_alias_declaration" => Some(SymbolKind::TypeAlias),
                "enum_declaration" => Some(SymbolKind::Enum),
                "enum_assignment" => Some(SymbolKind::EnumVariant),
                "function_declaration" | "generator_function_declaration" => Some(SymbolKind::Function),
                "method_definition" | "method_signature" | "abstract_method_signature" => {
                    Some(SymbolKind::Method)
                }
                "public_field_definition" | "property_signature" => Some(SymbolKind::Field),
                _ => None,
            },
            SupportedLang::Rust => match kind {
                "struct_item" => Some(SymbolKind::Struct),
                "enum_item" => Some(SymbolKind::Enum),
                "enum_variant" => Some(SymbolKind::EnumVariant),
                "trait_item" => Some(SymbolKind::Trait),
                "type_item" => Some(SymbolKind::TypeAlias),
                "mod_item" => Some(SymbolKind::Module),
                "macro_definition" => Some(SymbolKind::Macro),
                "const_item" | "static_item" => Some(SymbolKind::Constant),
                "field_declaration" => Some(SymbolKind::Field),
                "function_item" | "function_signature_item" => {
                    if scope_stack.is_empty() {
                        Some(SymbolKind::Function)
                    } else {
                        Some(SymbolKind::Method)
                    }
                }
                _ => None,
            },
            SupportedLang::Python => match kind {
                "class_definition" => Some(SymbolKind::Class),
                "function_definition" | "async_function_definition" => {
                    if scope_stack.is_empty() {
                        Some(SymbolKind::Function)
                    } else {
                        Some(SymbolKind::Method)
                    }
                }
                "assignment" if scope_stack.len() <= 1 => {
                    return self.extract_python_assignment_def(node, scope_stack);
                }
                _ => None,
            },
        }?;

        let name_node = self.find_def_name_node(node)?;
        let name = node_text(name_node, self.src).trim().to_string();
        if name.is_empty() {
            return None;
        }
        let parent_name = scope_stack.last().cloned();
        let qualified_name = self.qualified_with(scope_stack, &name);
        let pos = name_node.start_position();
        let end_line = node.end_position().row as u32 + 1;
        let signature = self.extract_signature(node, sym_kind);
        let return_or_type = self.extract_return_or_type(node, sym_kind);

        let next_scope = if sym_kind.is_type_container()
            || matches!(sym_kind, SymbolKind::Module)
            || (matches!(sym_kind, SymbolKind::Function | SymbolKind::Method)
                && matches!(self.lang, SupportedLang::Python))
        {
            Some(name.clone())
        } else {
            None
        };

        Some((
            ParsedDef {
                name,
                qualified_name,
                kind: sym_kind,
                line: pos.row as u32 + 1,
                col: pos.column as u32 + 1,
                end_line,
                parent_name,
                signature,
                return_or_type,
            },
            next_scope,
        ))
    }

    fn find_def_name_node<'n>(&self, node: Node<'n>) -> Option<Node<'n>> {
        if let Some(n) = node.child_by_field_name("name") {
            return Some(n);
        }
        if let Some(n) = node.child_by_field_name("declarator") {
            if let Some(inner) = n.child_by_field_name("name") {
                return Some(inner);
            }
            return Some(n);
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if matches!(
                child.kind(),
                "identifier" | "type_identifier" | "property_identifier" | "field_identifier"
            ) {
                return Some(child);
            }
        }
        None
    }

    fn extract_java_field_def(&self, node: Node<'_>, scope_stack: &[String]) -> Option<(ParsedDef, Option<String>)> {
        let type_node = node.child_by_field_name("type");
        let type_hint = type_node
            .map(|t| strip_type_arguments(node_text(t, self.src)))
            .filter(|s| !s.is_empty());
        let declarator = node.child_by_field_name("declarator")?;
        let name_node = declarator.child_by_field_name("name").or_else(|| {
            let mut cursor = declarator.walk();
            declarator
                .children(&mut cursor)
                .find(|c| c.kind() == "identifier")
        })?;
        let name = node_text(name_node, self.src).trim().to_string();
        if name.is_empty() {
            return None;
        }
        let raw_text = node_text(node, self.src);
        let sym_kind = if raw_text.contains("static") && raw_text.contains("final") {
            SymbolKind::Constant
        } else {
            SymbolKind::Field
        };
        let pos = name_node.start_position();
        Some((
            ParsedDef {
                name: name.clone(),
                qualified_name: self.qualified_with(scope_stack, &name),
                kind: sym_kind,
                line: pos.row as u32 + 1,
                col: pos.column as u32 + 1,
                end_line: node.end_position().row as u32 + 1,
                parent_name: scope_stack.last().cloned(),
                signature: self.extract_signature(node, sym_kind),
                return_or_type: type_hint,
            },
            None,
        ))
    }

    fn extract_ts_variable_defs(&mut self, node: Node<'_>, scope_stack: &[String]) {
        if !scope_stack.is_empty() {
            return;
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() != "variable_declarator" {
                continue;
            }
            let Some(name_node) = child.child_by_field_name("name") else {
                continue;
            };
            if name_node.kind() != "identifier" {
                continue;
            }
            let name = node_text(name_node, self.src).trim().to_string();
            if name.is_empty() {
                continue;
            }
            let value_node = child.child_by_field_name("value");
            let is_fn = value_node
                .map(|v| matches!(v.kind(), "arrow_function" | "function_expression" | "function"))
                .unwrap_or(false);
            let is_const = node_text(node, self.src).trim_start().starts_with("const ");
            if !is_fn && !is_const {
                continue;
            }
            let kind = if is_fn {
                SymbolKind::Function
            } else {
                SymbolKind::Constant
            };
            let ret_type = child
                .child_by_field_name("type")
                .map(|t| strip_type_arguments(node_text(t, self.src).trim_start_matches(':')))
                .filter(|s| !s.is_empty());
            let pos = name_node.start_position();
            self.skeleton.defs.push(ParsedDef {
                name: name.clone(),
                qualified_name: self.qualified_with(scope_stack, &name),
                kind,
                line: pos.row as u32 + 1,
                col: pos.column as u32 + 1,
                end_line: child.end_position().row as u32 + 1,
                parent_name: None,
                signature: Some(compact_ws(node_text(node, self.src), 110)),
                return_or_type: ret_type,
            });
        }
    }

    fn extract_python_assignment_def(&self, node: Node<'_>, scope_stack: &[String]) -> Option<(ParsedDef, Option<String>)> {
        let left = node.child_by_field_name("left")?;
        if left.kind() != "identifier" {
            return None;
        }
        let name = node_text(left, self.src).trim().to_string();
        if name.is_empty() {
            return None;
        }
        let sym_kind = if scope_stack.is_empty() {
            SymbolKind::Constant
        } else {
            SymbolKind::Field
        };
        let type_hint = node
            .child_by_field_name("type")
            .map(|t| strip_type_arguments(node_text(t, self.src)))
            .or_else(|| {
                node.child_by_field_name("right").and_then(|r| {
                    if r.kind() == "call" {
                        r.child_by_field_name("function")
                            .map(|f| strip_type_arguments(node_text(f, self.src)))
                    } else {
                        None
                    }
                })
            })
            .filter(|s| !s.is_empty());
        let pos = left.start_position();
        Some((
            ParsedDef {
                name: name.clone(),
                qualified_name: self.qualified_with(scope_stack, &name),
                kind: sym_kind,
                line: pos.row as u32 + 1,
                col: pos.column as u32 + 1,
                end_line: node.end_position().row as u32 + 1,
                parent_name: scope_stack.last().cloned(),
                signature: Some(compact_ws(node_text(node, self.src), 110)),
                return_or_type: type_hint,
            },
            None,
        ))
    }

    fn extract_signature(&self, node: Node<'_>, kind: SymbolKind) -> Option<String> {
        let raw = node_text(node, self.src);
        let header = match kind {
            SymbolKind::Field | SymbolKind::Constant | SymbolKind::TypeAlias | SymbolKind::EnumVariant => raw,
            _ => raw.split('{').next().unwrap_or(raw).split(":\n").next().unwrap_or(raw),
        };
        let sig = compact_ws(header, 120);
        if sig.is_empty() {
            None
        } else {
            Some(sig)
        }
    }

    fn extract_return_or_type(&self, node: Node<'_>, kind: SymbolKind) -> Option<String> {
        match self.lang {
            SupportedLang::Java => node
                .child_by_field_name("type")
                .map(|t| strip_type_arguments(node_text(t, self.src)))
                .filter(|s| !s.is_empty() && s != "void"),
            SupportedLang::TypeScript | SupportedLang::Tsx | SupportedLang::JavaScript => {
                let candidate = node
                    .child_by_field_name("return_type")
                    .or_else(|| node.child_by_field_name("type"));
                candidate
                    .map(|t| strip_type_arguments(node_text(t, self.src).trim_start_matches(':')))
                    .filter(|s| !s.is_empty() && s != "void")
            }
            SupportedLang::Rust => {
                if matches!(kind, SymbolKind::Field | SymbolKind::Constant | SymbolKind::TypeAlias) {
                    node.child_by_field_name("type")
                        .map(|t| strip_type_arguments(node_text(t, self.src)))
                        .filter(|s| !s.is_empty())
                } else {
                    node.child_by_field_name("return_type")
                        .map(|t| strip_type_arguments(node_text(t, self.src).trim_start_matches("->")))
                        .filter(|s| !s.is_empty())
                }
            }
            SupportedLang::Python => node
                .child_by_field_name("return_type")
                .map(|t| strip_type_arguments(node_text(t, self.src).trim_start_matches("->")))
                .filter(|s| !s.is_empty() && s != "None"),
        }
    }

    fn extract_hierarchy_for_type(&mut self, node: Node<'_>, sub_name: &str, line: u32) {
        let mut supers: Vec<String> = Vec::new();
        match self.lang {
            SupportedLang::Java => {
                if let Some(sc) = node.child_by_field_name("superclass") {
                    collect_java_type_names(sc, self.src, &mut supers);
                }
                if let Some(ifaces) = node.child_by_field_name("interfaces") {
                    collect_java_type_names(ifaces, self.src, &mut supers);
                }
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    if matches!(child.kind(), "superclass" | "super_interfaces" | "extends_interfaces") {
                        collect_java_type_names(child, self.src, &mut supers);
                    }
                }
            }
            SupportedLang::TypeScript | SupportedLang::Tsx | SupportedLang::JavaScript => {
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    if matches!(
                        child.kind(),
                        "class_heritage" | "extends_clause" | "extends_type_clause" | "implements_clause"
                    ) {
                        collect_ts_heritage_names(child, self.src, &mut supers);
                    }
                }
            }
            SupportedLang::Rust => {
                if node.kind() == "trait_item" {
                    if let Some(bounds) = node.child_by_field_name("bounds") {
                        collect_rust_type_names(bounds, self.src, &mut supers);
                    } else {
                        let mut cursor = node.walk();
                        for child in node.children(&mut cursor) {
                            if child.kind() == "trait_bounds" {
                                collect_rust_type_names(child, self.src, &mut supers);
                            }
                        }
                    }
                }
            }
            SupportedLang::Python => {
                if let Some(superclasses) = node.child_by_field_name("superclasses") {
                    let mut cursor = superclasses.walk();
                    for child in superclasses.children(&mut cursor) {
                        if matches!(child.kind(), "identifier" | "attribute") {
                            let s = strip_type_arguments(node_text(child, self.src));
                            if !s.is_empty() && s != "object" {
                                supers.push(s);
                            }
                        }
                    }
                }
            }
        }
        let mut seen = HashSet::new();
        for sup in supers {
            if !sup.is_empty() && sup != sub_name && seen.insert(sup.clone()) {
                self.skeleton.hierarchy_edges.push(ParsedHierarchyEdge {
                    sub_type: sub_name.to_string(),
                    super_type: sup,
                    sub_line: line,
                });
            }
        }
    }

    fn extract_rust_impl_target_and_trait(&mut self, node: Node<'_>) -> Option<String> {
        let type_node = node.child_by_field_name("type")?;
        let type_name = strip_type_arguments(node_text(type_node, self.src));
        if type_name.is_empty() {
            return None;
        }
        if let Some(trait_node) = node.child_by_field_name("trait") {
            let trait_name = strip_type_arguments(node_text(trait_node, self.src));
            if !trait_name.is_empty() && trait_name != type_name {
                self.skeleton.hierarchy_edges.push(ParsedHierarchyEdge {
                    sub_type: type_name.clone(),
                    super_type: trait_name,
                    sub_line: node.start_position().row as u32 + 1,
                });
            }
        }
        Some(type_name)
    }

    fn parse_java_import(&mut self, node: Node<'_>) {
        let raw = node_text(node, self.src)
            .trim()
            .trim_start_matches("import")
            .trim()
            .trim_start_matches("static")
            .trim_end_matches(';')
            .trim();
        if raw.is_empty() {
            return;
        }
        if let Some(prefix) = raw.strip_suffix(".*") {
            self.skeleton.imports.push(ParsedImport {
                imported_name: "*".to_string(),
                alias: None,
                module_path: prefix.to_string(),
                kind: ImportKind::Wildcard,
            });
        } else if let Some((module, name)) = raw.rsplit_once('.') {
            self.skeleton.imports.push(ParsedImport {
                imported_name: name.to_string(),
                alias: None,
                module_path: module.to_string(),
                kind: ImportKind::Direct,
            });
        }
    }

    fn parse_ts_import(&mut self, node: Node<'_>) {
        let module = node
            .child_by_field_name("source")
            .map(|n| {
                node_text(n, self.src)
                    .trim()
                    .trim_matches(|c| c == '\'' || c == '"')
                    .to_string()
            })
            .unwrap_or_default();
        if module.is_empty() {
            return;
        }
        let text = node_text(node, self.src);
        let Some(import_clause_pos) = text.find("import") else {
            return;
        };
        let header = text[import_clause_pos + 6..]
            .split("from")
            .next()
            .unwrap_or("")
            .trim()
            .trim_start_matches("type ")
            .trim();
        if header.is_empty() {
            self.skeleton.imports.push(ParsedImport {
                imported_name: module.clone(),
                alias: None,
                module_path: module,
                kind: ImportKind::ModuleNamespace,
            });
            return;
        }
        if let Some(brace_start) = header.find('{') {
            let before = header[..brace_start].trim().trim_end_matches(',').trim();
            if !before.is_empty() {
                self.skeleton.imports.push(ParsedImport {
                    imported_name: before.to_string(),
                    alias: None,
                    module_path: module.clone(),
                    kind: ImportKind::Direct,
                });
            }
            if let Some(brace_end) = header.rfind('}') {
                for spec in header[brace_start + 1..brace_end].split(',') {
                    let spec = spec.trim().trim_start_matches("type ").trim();
                    if spec.is_empty() {
                        continue;
                    }
                    if let Some((orig, alias)) = spec.split_once(" as ") {
                        self.skeleton.imports.push(ParsedImport {
                            imported_name: orig.trim().to_string(),
                            alias: Some(alias.trim().to_string()),
                            module_path: module.clone(),
                            kind: ImportKind::Alias,
                        });
                    } else {
                        self.skeleton.imports.push(ParsedImport {
                            imported_name: spec.to_string(),
                            alias: None,
                            module_path: module.clone(),
                            kind: ImportKind::Direct,
                        });
                    }
                }
            }
        } else if let Some(ns_alias) = header.strip_prefix("* as ") {
            self.skeleton.imports.push(ParsedImport {
                imported_name: "*".to_string(),
                alias: Some(ns_alias.trim().to_string()),
                module_path: module,
                kind: ImportKind::ModuleNamespace,
            });
        } else {
            self.skeleton.imports.push(ParsedImport {
                imported_name: header.to_string(),
                alias: None,
                module_path: module,
                kind: ImportKind::Direct,
            });
        }
    }

    fn try_parse_js_require_import(&mut self, node: Node<'_>) -> bool {
        let text = node_text(node, self.src);
        let Some(req_pos) = text.find("require(") else {
            return false;
        };
        let rest = &text[req_pos + 8..];
        let Some(end_paren) = rest.find(')') else {
            return false;
        };
        let mod_path = rest[..end_paren]
            .trim()
            .trim_matches(|c| c == '\'' || c == '"');
        if mod_path.is_empty() {
            return false;
        }
        let lhs = text[..req_pos]
            .split('=')
            .next()
            .unwrap_or("")
            .trim()
            .trim_start_matches("const ")
            .trim_start_matches("let ")
            .trim_start_matches("var ")
            .trim();
        if let Some(inner) = lhs.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            for item in inner.split(',') {
                let item = item.trim();
                if let Some((orig, alias)) = item.split_once(':') {
                    self.skeleton.imports.push(ParsedImport {
                        imported_name: orig.trim().to_string(),
                        alias: Some(alias.trim().to_string()),
                        module_path: mod_path.to_string(),
                        kind: ImportKind::Alias,
                    });
                } else if !item.is_empty() {
                    self.skeleton.imports.push(ParsedImport {
                        imported_name: item.to_string(),
                        alias: None,
                        module_path: mod_path.to_string(),
                        kind: ImportKind::Direct,
                    });
                }
            }
        } else if !lhs.is_empty() {
            self.skeleton.imports.push(ParsedImport {
                imported_name: lhs.to_string(),
                alias: None,
                module_path: mod_path.to_string(),
                kind: ImportKind::ModuleNamespace,
            });
        }
        true
    }

    fn parse_rust_use(&mut self, node: Node<'_>) {
        let raw = node_text(node, self.src)
            .trim()
            .trim_start_matches("pub ")
            .trim_start_matches("use ")
            .trim_end_matches(';')
            .trim();
        expand_rust_use_tree(raw, "", &mut self.skeleton.imports);
    }

    fn parse_python_import(&mut self, node: Node<'_>) {
        let raw = compact_ws(node_text(node, self.src), 240);
        if let Some(rest) = raw.strip_prefix("from ") {
            let Some((module, items_part)) = rest.split_once(" import ") else {
                return;
            };
            let module = module.trim();
            let items = items_part.trim().trim_matches(|c| c == '(' || c == ')');
            for part in items.split(',') {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                if part == "*" {
                    self.skeleton.imports.push(ParsedImport {
                        imported_name: "*".to_string(),
                        alias: None,
                        module_path: module.to_string(),
                        kind: ImportKind::Wildcard,
                    });
                } else if let Some((orig, alias)) = part.split_once(" as ") {
                    self.skeleton.imports.push(ParsedImport {
                        imported_name: orig.trim().to_string(),
                        alias: Some(alias.trim().to_string()),
                        module_path: module.to_string(),
                        kind: ImportKind::Alias,
                    });
                } else {
                    self.skeleton.imports.push(ParsedImport {
                        imported_name: part.to_string(),
                        alias: None,
                        module_path: module.to_string(),
                        kind: ImportKind::Direct,
                    });
                }
            }
        } else if let Some(rest) = raw.strip_prefix("import ") {
            for part in rest.split(',') {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                if let Some((mod_name, alias)) = part.split_once(" as ") {
                    let mod_name = mod_name.trim();
                    let short = mod_name.rsplit('.').next().unwrap_or(mod_name);
                    self.skeleton.imports.push(ParsedImport {
                        imported_name: short.to_string(),
                        alias: Some(alias.trim().to_string()),
                        module_path: mod_name.to_string(),
                        kind: ImportKind::ModuleNamespace,
                    });
                } else {
                    let short = part.rsplit('.').next().unwrap_or(part);
                    self.skeleton.imports.push(ParsedImport {
                        imported_name: short.to_string(),
                        alias: None,
                        module_path: part.to_string(),
                        kind: ImportKind::ModuleNamespace,
                    });
                }
            }
        }
    }
}

fn expand_rust_use_tree(tree: &str, prefix: &str, out: &mut Vec<ParsedImport>) {
    let t = tree.trim();
    if t.is_empty() {
        return;
    }
    if let Some(brace_open) = t.find('{') {
        if let Some(brace_close) = t.rfind('}') {
            let head = t[..brace_open].trim().trim_end_matches("::");
            let next_prefix = if prefix.is_empty() {
                head.to_string()
            } else if head.is_empty() {
                prefix.to_string()
            } else {
                format!("{prefix}::{head}")
            };
            let inner = &t[brace_open + 1..brace_close];
            let mut depth = 0i32;
            let mut start = 0usize;
            for (idx, ch) in inner.char_indices() {
                match ch {
                    '{' => depth += 1,
                    '}' => depth -= 1,
                    ',' if depth == 0 => {
                        expand_rust_use_tree(&inner[start..idx], &next_prefix, out);
                        start = idx + 1;
                    }
                    _ => {}
                }
            }
            expand_rust_use_tree(&inner[start..], &next_prefix, out);
            return;
        }
    }
    let full = if prefix.is_empty() {
        t.to_string()
    } else if t == "self" {
        prefix.to_string()
    } else {
        format!("{prefix}::{t}")
    };
    if let Some((orig, alias)) = full.split_once(" as ") {
        let orig = orig.trim();
        let (mod_path, name) = orig.rsplit_once("::").unwrap_or(("", orig));
        out.push(ParsedImport {
            imported_name: name.to_string(),
            alias: Some(alias.trim().to_string()),
            module_path: mod_path.to_string(),
            kind: ImportKind::Alias,
        });
    } else if let Some(mod_path) = full.strip_suffix("::*") {
        out.push(ParsedImport {
            imported_name: "*".to_string(),
            alias: None,
            module_path: mod_path.to_string(),
            kind: ImportKind::Wildcard,
        });
    } else if let Some((mod_path, name)) = full.rsplit_once("::") {
        out.push(ParsedImport {
            imported_name: name.to_string(),
            alias: None,
            module_path: mod_path.to_string(),
            kind: ImportKind::Direct,
        });
    }
}

fn collect_java_type_names(node: Node<'_>, src: &[u8], out: &mut Vec<String>) {
    if matches!(node.kind(), "type_identifier" | "identifier") {
        let name = node_text(node, src).trim().to_string();
        if !name.is_empty() {
            out.push(name);
        }
        return;
    }
    if node.kind() == "scoped_type_identifier" {
        let full = node_text(node, src);
        let short = strip_type_arguments(full);
        if !short.is_empty() {
            out.push(short);
        }
        return;
    }
    if node.kind() == "type_arguments" {
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_java_type_names(child, src, out);
    }
}

fn collect_ts_heritage_names(node: Node<'_>, src: &[u8], out: &mut Vec<String>) {
    if matches!(node.kind(), "type_identifier" | "identifier") {
        let s = node_text(node, src).trim().to_string();
        if !s.is_empty() {
            out.push(s);
        }
        return;
    }
    if node.kind() == "member_expression" || node.kind() == "nested_type_identifier" {
        let s = strip_type_arguments(node_text(node, src));
        if !s.is_empty() {
            out.push(s);
        }
        return;
    }
    if node.kind() == "type_arguments" {
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_ts_heritage_names(child, src, out);
    }
}

fn collect_rust_type_names(node: Node<'_>, src: &[u8], out: &mut Vec<String>) {
    if matches!(node.kind(), "type_identifier" | "scoped_type_identifier") {
        let s = strip_type_arguments(node_text(node, src));
        if !s.is_empty() {
            out.push(s);
        }
        return;
    }
    if node.kind() == "type_arguments" {
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_rust_type_names(child, src, out);
    }
}

pub fn extract_file_outline(rel_path: &Path, content: &str) -> Vec<FileOutlineItem> {
    if crate::maven_pom::is_maven_pom(rel_path) {
        return crate::maven_pom::extract_maven_pom_outline(content);
    }
    let Some(skel) = parse_file_skeleton(rel_path, content) else {
        return Vec::new();
    };
    let mut items = Vec::with_capacity(skel.defs.len());
    for def in skel.defs {
        let depth = if def.parent_name.is_none() {
            0
        } else if def.qualified_name.matches('.').count() > 1 {
            2
        } else {
            1
        };
        items.push(FileOutlineItem {
            name: def.name,
            kind: def.kind,
            line: def.line,
            col: def.col,
            end_line: def.end_line,
            parent_name: def.parent_name,
            signature: def.signature,
            depth,
        });
    }
    items
}

fn char_col_to_byte_col(line_str: &str, col_1based: u32) -> usize {
    let target_chars = col_1based.saturating_sub(1) as usize;
    line_str
        .char_indices()
        .nth(target_chars)
        .map(|(b, _)| b)
        .unwrap_or(line_str.len())
}

fn byte_col_to_char_col_1based(line_str: &str, byte_col: usize) -> u32 {
    let clamped = byte_col.min(line_str.len());
    let mut chars = 0u32;
    for (idx, _) in line_str.char_indices() {
        if idx >= clamped {
            break;
        }
        chars += 1;
    }
    chars + 1
}

pub fn analyze_cursor_context(
    rel_path: &Path,
    content: &str,
    line_1based: u32,
    col_1based: u32,
    same_file_defs: &[SymbolDef],
) -> NavContext {
    let lines: Vec<&str> = content.lines().collect();
    let row = line_1based.saturating_sub(1) as usize;
    let line_str = lines.get(row).copied().unwrap_or("");
    let byte_col = char_col_to_byte_col(line_str, col_1based);

    let Some((lang, prepared)) = prepare_source_for_parse(rel_path, content) else {
        if crate::maven_pom::is_maven_pom(rel_path) {
            return maven_fqcn_fallback_context(line_1based, col_1based, line_str);
        }
        return NavContext {
            cursor_kind: NavCursorKind::NonNavigable,
            token: String::new(),
            receiver_expr: None,
            receiver_type_hint: None,
            symbol_type_hint: None,
            qualifier_prefix: None,
            resolved_import_module: None,
            local_def_pos: None,
            enclosing_type: None,
            enclosing_callable: None,
            at_declaration_def: None,
            expected_arity: None,
            token_range: (line_1based, col_1based, line_1based, col_1based),
        };
    };
    let Some(tree) = parse_tree(lang, &prepared) else {
        return fallback_word_context(line_1based, col_1based, line_str);
    };
    let src = prepared.as_bytes();
    let point = Point::new(row, byte_col);
    let Some(mut node) = tree.root_node().descendant_for_point_range(point, point) else {
        return fallback_word_context(line_1based, col_1based, line_str);
    };

    // If landed on punctuation like '.' or '(' right next to identifier, peek 1 byte left
    if !is_ident_node_kind(node.kind()) && byte_col > 0 {
        let left_point = Point::new(row, byte_col.saturating_sub(1));
        if let Some(left_node) = tree.root_node().descendant_for_point_range(left_point, left_point)
        {
            if is_ident_node_kind(left_node.kind()) {
                node = left_node;
            }
        }
    }

    if is_non_navigable_node(node) {
        return NavContext {
            cursor_kind: NavCursorKind::NonNavigable,
            token: String::new(),
            receiver_expr: None,
            receiver_type_hint: None,
            symbol_type_hint: None,
            qualifier_prefix: None,
            resolved_import_module: None,
            local_def_pos: None,
            enclosing_type: None,
            enclosing_callable: None,
            at_declaration_def: None,
            expected_arity: None,
            token_range: (line_1based, col_1based, line_1based, col_1based),
        };
    }

    let token = extract_token_text(node, src);
    if token.is_empty() || is_common_keyword(&token) {
        return NavContext {
            cursor_kind: NavCursorKind::NonNavigable,
            token,
            receiver_expr: None,
            receiver_type_hint: None,
            symbol_type_hint: None,
            qualifier_prefix: None,
            resolved_import_module: None,
            local_def_pos: None,
            enclosing_type: None,
            enclosing_callable: None,
            at_declaration_def: None,
            expected_arity: None,
            token_range: (line_1based, col_1based, line_1based, col_1based),
        };
    }

    let sp = node.start_position();
    let ep = node.end_position();
    let s_line_str = lines.get(sp.row).copied().unwrap_or(line_str);
    let e_line_str = lines.get(ep.row).copied().unwrap_or(line_str);
    let token_range = (
        sp.row as u32 + 1,
        byte_col_to_char_col_1based(s_line_str, sp.column),
        ep.row as u32 + 1,
        byte_col_to_char_col_1based(e_line_str, ep.column),
    );

    let (enclosing_type, enclosing_callable, local_vars) =
        collect_enclosing_scope_and_locals(node, lang, src, lines.as_slice());

    let skel = parse_file_skeleton(rel_path, content);
    let imports = skel.as_ref().map(|s| s.imports.as_slice()).unwrap_or(&[]);

    // Check if cursor is directly on a declaration name in current file
    let at_declaration_def = same_file_defs
        .iter()
        .find(|d| d.line == token_range.0 && d.name == token)
        .cloned()
        .or_else(|| {
            if is_declaration_name_node(node) {
                skel.as_ref().and_then(|s| {
                    s.defs
                        .iter()
                        .find(|d| d.line == token_range.0 && d.name == token)
                        .map(|d| SymbolDef {
                            name: d.name.clone(),
                            qualified_name: d.qualified_name.clone(),
                            kind: d.kind,
                            file: rel_path.to_path_buf(),
                            line: d.line,
                            col: d.col,
                            end_line: d.end_line,
                            parent_name: d.parent_name.clone(),
                            package_ns: s.package_ns.clone(),
                            signature: d.signature.clone(),
                            return_or_type: d.return_or_type.clone(),
                            repo_id: String::new(),
                        })
                })
            } else {
                None
            }
        });

    let (mut cursor_kind, receiver_expr, qualifier_prefix, expected_arity) =
        classify_cursor_usage(node, lang, src, &token, at_declaration_def.is_some());

    let mut receiver_type_hint = receiver_expr.as_deref().and_then(|recv| {
        resolve_receiver_type_hint(recv, enclosing_type.as_deref(), &local_vars, imports)
    });

    if receiver_type_hint.is_none() && qualifier_prefix.is_some() {
        receiver_type_hint = qualifier_prefix
            .as_deref()
            .map(strip_type_arguments)
            .filter(|s| !s.is_empty());
    }

    let lookup_name = receiver_type_hint.as_deref().unwrap_or(&token);
    let resolved_import_module = imports.iter().find_map(|imp| {
        if imp.alias.as_deref() == Some(lookup_name) || imp.imported_name == lookup_name {
            Some(imp.module_path.clone())
        } else {
            None
        }
    });

    let local_match = if receiver_expr.is_none()
        && qualifier_prefix.is_none()
        && !matches!(
            cursor_kind,
            NavCursorKind::TypeRef
                | NavCursorKind::ImportPath
                | NavCursorKind::SuperOrInterface
                | NavCursorKind::DeclarationName
        ) {
        local_vars.get(&token).cloned()
    } else {
        None
    };
    let local_def_pos = local_match.as_ref().map(|(l, c, _)| (*l, *c));
    let symbol_type_hint = local_match
        .and_then(|(_, _, ty)| ty)
        .or_else(|| {
            at_declaration_def
                .as_ref()
                .and_then(|d| d.return_or_type.clone())
        });

    if matches!(cursor_kind, NavCursorKind::Identifier) && token.chars().next().is_some_and(|c| c.is_uppercase()) {
        cursor_kind = NavCursorKind::TypeRef;
    }

    NavContext {
        cursor_kind,
        token,
        receiver_expr,
        receiver_type_hint,
        symbol_type_hint,
        qualifier_prefix,
        resolved_import_module,
        local_def_pos,
        enclosing_type,
        enclosing_callable,
        at_declaration_def,
        expected_arity,
        token_range,
    }
}

fn maven_fqcn_fallback_context(line: u32, col: u32, line_str: &str) -> NavContext {
    let byte_col = char_col_to_byte_col(line_str, col);
    let bytes = line_str.as_bytes();
    let is_fqcn = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'$');
    let mut start = byte_col.min(bytes.len());
    let mut end = start;
    while start > 0 && is_fqcn(bytes[start - 1]) {
        start -= 1;
    }
    while end < bytes.len() && is_fqcn(bytes[end]) {
        end += 1;
    }
    let full = std::str::from_utf8(&bytes[start..end]).unwrap_or("");
    if full.contains('.')
        && let Some((pkg, cls)) = full.rsplit_once('.')
        && cls.chars().next().is_some_and(|c| c.is_ascii_uppercase())
    {
        return NavContext {
            cursor_kind: NavCursorKind::TypeRef,
            token: cls.to_string(),
            receiver_expr: None,
            receiver_type_hint: None,
            symbol_type_hint: None,
            qualifier_prefix: (!pkg.is_empty()).then(|| pkg.to_string()),
            resolved_import_module: Some(full.to_string()),
            local_def_pos: None,
            enclosing_type: None,
            enclosing_callable: None,
            at_declaration_def: None,
            expected_arity: None,
            token_range: (
                line,
                byte_col_to_char_col_1based(line_str, start),
                line,
                byte_col_to_char_col_1based(line_str, end),
            ),
        };
    }
    NavContext {
        cursor_kind: NavCursorKind::NonNavigable,
        token: String::new(),
        receiver_expr: None,
        receiver_type_hint: None,
        symbol_type_hint: None,
        qualifier_prefix: None,
        resolved_import_module: None,
        local_def_pos: None,
        enclosing_type: None,
        enclosing_callable: None,
        at_declaration_def: None,
        expected_arity: None,
        token_range: (line, col, line, col),
    }
}

fn fallback_word_context(line: u32, col: u32, line_str: &str) -> NavContext {
    let byte_col = char_col_to_byte_col(line_str, col);
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let bytes = line_str.as_bytes();
    let mut start = byte_col.min(bytes.len());
    let mut end = start;
    while start > 0 && is_word(bytes[start - 1]) {
        start -= 1;
    }
    while end < bytes.len() && is_word(bytes[end]) {
        end += 1;
    }
    let token = std::str::from_utf8(&bytes[start..end])
        .unwrap_or("")
        .to_string();
    let kind = if token.is_empty() || is_common_keyword(&token) {
        NavCursorKind::NonNavigable
    } else {
        NavCursorKind::Identifier
    };
    NavContext {
        cursor_kind: kind,
        token,
        receiver_expr: None,
        receiver_type_hint: None,
        symbol_type_hint: None,
        qualifier_prefix: None,
        resolved_import_module: None,
        local_def_pos: None,
        enclosing_type: None,
        enclosing_callable: None,
        at_declaration_def: None,
        expected_arity: None,
        token_range: (
            line,
            byte_col_to_char_col_1based(line_str, start),
            line,
            byte_col_to_char_col_1based(line_str, end),
        ),
    }
}

fn is_ident_node_kind(kind: &str) -> bool {
    matches!(
        kind,
        "identifier"
            | "type_identifier"
            | "property_identifier"
            | "field_identifier"
            | "shorthand_property_identifier"
            | "shorthand_property_identifier_pattern"
            | "package_identifier"
    )
}

fn is_non_navigable_node(node: Node<'_>) -> bool {
    let mut cur = Some(node);
    while let Some(n) = cur {
        let k = n.kind();
        if k.contains("comment")
            || matches!(
                k,
                "string"
                    | "string_literal"
                    | "string_fragment"
                    | "template_string"
                    | "raw_string_literal"
                    | "char_literal"
                    | "character_literal"
                    | "number_literal"
                    | "integer_literal"
                    | "float_literal"
                    | "boolean_literal"
                    | "null_literal"
            )
        {
            return true;
        }
        cur = n.parent();
    }
    false
}

fn extract_token_text(node: Node<'_>, src: &[u8]) -> String {
    if is_ident_node_kind(node.kind()) {
        return node_text(node, src).trim().to_string();
    }
    let raw = node_text(node, src).trim();
    if raw
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
    {
        return raw.to_string();
    }
    String::new()
}

fn is_declaration_name_node(node: Node<'_>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    if let Some(name_child) = parent.child_by_field_name("name") {
        if name_child.id() == node.id()
            && matches!(
                parent.kind(),
                "class_declaration"
                    | "abstract_class_declaration"
                    | "record_declaration"
                    | "interface_declaration"
                    | "trait_item"
                    | "struct_item"
                    | "enum_declaration"
                    | "enum_item"
                    | "enum_variant"
                    | "method_declaration"
                    | "constructor_declaration"
                    | "method_definition"
                    | "method_signature"
                    | "function_declaration"
                    | "function_item"
                    | "function_definition"
                    | "class_definition"
                    | "type_alias_declaration"
                    | "type_item"
                    | "field_declaration"
                    | "variable_declarator"
            )
        {
            return true;
        }
    }
    false
}

fn classify_cursor_usage(
    node: Node<'_>,
    _lang: SupportedLang,
    src: &[u8],
    token: &str,
    is_decl_name: bool,
) -> (NavCursorKind, Option<String>, Option<String>, Option<usize>) {
    let mut anc = node.parent();
    let mut in_import = false;
    let mut in_super = false;
    let mut in_type = matches!(node.kind(), "type_identifier");
    let mut receiver_expr: Option<String> = None;
    let mut qualifier_prefix: Option<String> = None;
    let mut expected_arity: Option<usize> = None;
    let mut is_call = false;

    if let Some(p) = anc {
        match p.kind() {
            "method_invocation" => {
                if p.child_by_field_name("name").map(|n| n.id()) == Some(node.id()) {
                    is_call = true;
                    receiver_expr = p
                        .child_by_field_name("object")
                        .map(|o| node_text(o, src).trim().to_string());
                    expected_arity = p.child_by_field_name("arguments").map(count_call_args);
                }
            }
            "field_access" | "member_expression" => {
                if p.child_by_field_name("field")
                    .or_else(|| p.child_by_field_name("property"))
                    .map(|n| n.id())
                    == Some(node.id())
                {
                    receiver_expr = p
                        .child_by_field_name("object")
                        .map(|o| node_text(o, src).trim().to_string());
                    if let Some(gp) = p.parent() {
                        if matches!(gp.kind(), "call_expression" | "new_expression") {
                            is_call = true;
                            expected_arity =
                                gp.child_by_field_name("arguments").map(count_call_args);
                        }
                    }
                }
            }
            "field_expression" => {
                if p.child_by_field_name("field").map(|n| n.id()) == Some(node.id()) {
                    receiver_expr = p
                        .child_by_field_name("value")
                        .map(|v| node_text(v, src).trim().to_string());
                    if let Some(gp) = p.parent() {
                        if gp.kind() == "call_expression" {
                            is_call = true;
                            expected_arity =
                                gp.child_by_field_name("arguments").map(count_call_args);
                        }
                    }
                }
            }
            "attribute" => {
                if p.child_by_field_name("attribute").map(|n| n.id()) == Some(node.id()) {
                    receiver_expr = p
                        .child_by_field_name("object")
                        .map(|o| node_text(o, src).trim().to_string());
                    if let Some(gp) = p.parent() {
                        if gp.kind() == "call" {
                            is_call = true;
                            expected_arity =
                                gp.child_by_field_name("arguments").map(count_call_args);
                        }
                    }
                }
            }
            "scoped_identifier" | "scoped_type_identifier" | "nested_type_identifier" => {
                if p.child_by_field_name("name").map(|n| n.id()) == Some(node.id()) {
                    qualifier_prefix = p
                        .child_by_field_name("path")
                        .or_else(|| p.child_by_field_name("scope"))
                        .map(|q| node_text(q, src).trim().to_string());
                    if let Some(gp) = p.parent() {
                        if gp.kind() == "call_expression" {
                            is_call = true;
                            expected_arity =
                                gp.child_by_field_name("arguments").map(count_call_args);
                        }
                    }
                }
            }
            "call_expression" | "call" | "object_creation_expression" | "new_expression" => {
                is_call = true;
                expected_arity = p.child_by_field_name("arguments").map(count_call_args);
            }
            _ => {}
        }
    }

    while let Some(a) = anc {
        let k = a.kind();
        if matches!(
            k,
            "import_declaration" | "import_statement" | "import_from_statement" | "use_declaration"
        ) {
            in_import = true;
        }
        if matches!(
            k,
            "superclass"
                | "super_interfaces"
                | "extends_interfaces"
                | "class_heritage"
                | "extends_clause"
                | "extends_type_clause"
                | "implements_clause"
                | "trait_bounds"
        ) || (k == "impl_item"
            && a.child_by_field_name("trait")
                .map(|t| node_text(t, src).contains(token))
                .unwrap_or(false))
        {
            in_super = true;
        }
        if matches!(
            k,
            "type_annotation"
                | "generic_type"
                | "object_creation_expression"
                | "new_expression"
                | "type_arguments"
        ) {
            in_type = true;
        }
        anc = a.parent();
    }

    let cursor_kind = if is_decl_name {
        NavCursorKind::DeclarationName
    } else if in_import {
        NavCursorKind::ImportPath
    } else if in_super {
        NavCursorKind::SuperOrInterface
    } else if is_call {
        NavCursorKind::MethodCall
    } else if receiver_expr.is_some() || qualifier_prefix.is_some() {
        NavCursorKind::QualifiedMember
    } else if in_type {
        NavCursorKind::TypeRef
    } else {
        NavCursorKind::Identifier
    };

    (cursor_kind, receiver_expr, qualifier_prefix, expected_arity)
}

fn count_call_args(args_node: Node<'_>) -> usize {
    let mut count = 0usize;
    let mut cursor = args_node.walk();
    for child in args_node.children(&mut cursor) {
        if child.is_named() {
            count += 1;
        }
    }
    count
}

type LocalVarMap = HashMap<String, (u32, u32, Option<String>)>;

fn collect_enclosing_scope_and_locals(
    node: Node<'_>,
    lang: SupportedLang,
    src: &[u8],
    lines: &[&str],
) -> (Option<String>, Option<String>, LocalVarMap) {
    let mut scopes = Vec::new();
    let mut cur = node.parent();
    while let Some(n) = cur {
        scopes.push(n);
        cur = n.parent();
    }
    scopes.reverse();

    let cursor_byte = node.start_byte();
    let mut enclosing_type: Option<String> = None;
    let mut enclosing_callable: Option<String> = None;
    let mut locals: LocalVarMap = HashMap::new();

    for scope in scopes {
        let kind = scope.kind();
        match kind {
            "class_declaration"
            | "abstract_class_declaration"
            | "record_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "struct_item"
            | "trait_item"
            | "enum_item"
            | "class_definition" => {
                if let Some(n) = scope.child_by_field_name("name") {
                    enclosing_type = Some(node_text(n, src).trim().to_string());
                }
                collect_type_fields(scope, lang, src, lines, &mut locals);
            }
            "impl_item" => {
                if let Some(n) = scope.child_by_field_name("type") {
                    enclosing_type = Some(strip_type_arguments(node_text(n, src)));
                }
            }
            "method_declaration"
            | "constructor_declaration"
            | "method_definition"
            | "function_declaration"
            | "function_expression"
            | "arrow_function"
            | "function_item"
            | "function_definition"
            | "async_function_definition" => {
                if let Some(n) = scope.child_by_field_name("name") {
                    enclosing_callable = Some(node_text(n, src).trim().to_string());
                }
                collect_params(scope, lang, src, lines, &mut locals);
            }
            "block" | "statement_block" | "compound_statement" | "program" | "source_file"
            | "module" => {
                collect_block_local_vars(scope, lang, src, lines, cursor_byte, &mut locals);
            }
            "for_statement" | "enhanced_for_statement" | "for_expression" | "catch_clause" => {
                collect_params(scope, lang, src, lines, &mut locals);
            }
            _ => {}
        }
    }

    (enclosing_type, enclosing_callable, locals)
}

fn record_local(
    locals: &mut LocalVarMap,
    name_node: Node<'_>,
    src: &[u8],
    lines: &[&str],
    type_hint: Option<String>,
) {
    let name = node_text(name_node, src).trim().to_string();
    if name.is_empty() || is_common_keyword(&name) {
        return;
    }
    let pos = name_node.start_position();
    let line_str = lines.get(pos.row).copied().unwrap_or("");
    locals.insert(
        name,
        (
            pos.row as u32 + 1,
            byte_col_to_char_col_1based(line_str, pos.column),
            type_hint.filter(|s| !s.is_empty()),
        ),
    );
}

fn collect_type_fields(
    type_node: Node<'_>,
    _lang: SupportedLang,
    src: &[u8],
    lines: &[&str],
    locals: &mut LocalVarMap,
) {
    let mut stack = vec![type_node];
    while let Some(cur) = stack.pop() {
        let k = cur.kind();
        if matches!(
            k,
            "field_declaration" | "public_field_definition" | "property_signature"
        ) {
            let ty = cur
                .child_by_field_name("type")
                .map(|t| strip_type_arguments(node_text(t, src).trim_start_matches(':')));
            let target = cur
                .child_by_field_name("declarator")
                .and_then(|d| d.child_by_field_name("name"))
                .or_else(|| cur.child_by_field_name("name"));
            if let Some(n) = target {
                record_local(locals, n, src, lines, ty);
            }
            continue;
        }
        if !matches!(k, "class_body" | "declaration_list" | "field_declaration_list")
            && cur.id() != type_node.id()
        {
            continue;
        }
        let mut cursor = cur.walk();
        for child in cur.children(&mut cursor) {
            stack.push(child);
        }
    }
}

fn collect_params(
    fn_node: Node<'_>,
    _lang: SupportedLang,
    src: &[u8],
    lines: &[&str],
    locals: &mut LocalVarMap,
) {
    let mut stack = Vec::new();
    if let Some(p) = fn_node.child_by_field_name("parameters") {
        stack.push(p);
    } else {
        let mut c = fn_node.walk();
        for child in fn_node.children(&mut c) {
            if matches!(
                child.kind(),
                "formal_parameters" | "parameters" | "parameter" | "formal_parameter"
            ) {
                stack.push(child);
            }
        }
    }
    while let Some(cur) = stack.pop() {
        match cur.kind() {
            "formal_parameter" | "required_parameter" | "optional_parameter" | "parameter" => {
                let ty = cur
                    .child_by_field_name("type")
                    .map(|t| strip_type_arguments(node_text(t, src).trim_start_matches(':')));
                let n = cur
                    .child_by_field_name("pattern")
                    .or_else(|| cur.child_by_field_name("name"))
                    .or_else(|| {
                        let mut c = cur.walk();
                        cur.children(&mut c).find(|ch| ch.kind() == "identifier")
                    });
                if let Some(name_node) = n {
                    if name_node.kind() == "identifier" {
                        record_local(locals, name_node, src, lines, ty);
                    }
                }
            }
            "typed_parameter" | "typed_default_parameter" => {
                let ty = cur
                    .child_by_field_name("type")
                    .map(|t| strip_type_arguments(node_text(t, src)));
                let mut c = cur.walk();
                if let Some(name_node) = cur.children(&mut c).find(|ch| ch.kind() == "identifier") {
                    record_local(locals, name_node, src, lines, ty);
                }
            }
            "identifier" => {
                record_local(locals, cur, src, lines, None);
            }
            _ => {
                let mut c = cur.walk();
                for child in cur.children(&mut c) {
                    stack.push(child);
                }
            }
        }
    }
}

fn collect_block_local_vars(
    block: Node<'_>,
    _lang: SupportedLang,
    src: &[u8],
    lines: &[&str],
    cursor_byte: usize,
    locals: &mut LocalVarMap,
) {
    let mut cursor = block.walk();
    for stmt in block.children(&mut cursor) {
        if stmt.start_byte() >= cursor_byte {
            break;
        }
        match stmt.kind() {
            "local_variable_declaration" => {
                let explicit_ty = stmt
                    .child_by_field_name("type")
                    .map(|t| strip_type_arguments(node_text(t, src)))
                    .filter(|s| s != "var");
                if let Some(decl) = stmt.child_by_field_name("declarator") {
                    let ty = explicit_ty.or_else(|| {
                        decl.child_by_field_name("value")
                            .and_then(|v| infer_rhs_type(v, src))
                    });
                    if let Some(n) = decl.child_by_field_name("name") {
                        record_local(locals, n, src, lines, ty);
                    }
                }
            }
            "lexical_declaration" | "variable_declaration" => {
                let mut c = stmt.walk();
                for child in stmt.children(&mut c) {
                    if child.kind() == "variable_declarator" {
                        let ty = child
                            .child_by_field_name("type")
                            .map(|t| strip_type_arguments(node_text(t, src).trim_start_matches(':')))
                            .or_else(|| {
                                child
                                    .child_by_field_name("value")
                                    .and_then(|v| infer_rhs_type(v, src))
                            });
                        if let Some(n) = child.child_by_field_name("name") {
                            if n.kind() == "identifier" {
                                record_local(locals, n, src, lines, ty);
                            }
                        }
                    }
                }
            }
            "let_declaration" => {
                let ty = stmt
                    .child_by_field_name("type")
                    .map(|t| strip_type_arguments(node_text(t, src)))
                    .or_else(|| {
                        stmt.child_by_field_name("value")
                            .and_then(|v| infer_rhs_type(v, src))
                    });
                if let Some(pat) = stmt.child_by_field_name("pattern") {
                    if pat.kind() == "identifier" {
                        record_local(locals, pat, src, lines, ty);
                    }
                }
            }
            "expression_statement" => {
                let mut c = stmt.walk();
                for child in stmt.children(&mut c) {
                    if child.kind() == "assignment" {
                        let ty = child
                            .child_by_field_name("type")
                            .map(|t| strip_type_arguments(node_text(t, src)))
                            .or_else(|| {
                                child
                                    .child_by_field_name("right")
                                    .and_then(|v| infer_rhs_type(v, src))
                            });
                        if let Some(left) = child.child_by_field_name("left") {
                            if left.kind() == "identifier" {
                                record_local(locals, left, src, lines, ty);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn infer_rhs_type(rhs: Node<'_>, src: &[u8]) -> Option<String> {
    match rhs.kind() {
        "object_creation_expression" => rhs
            .child_by_field_name("type")
            .map(|t| strip_type_arguments(node_text(t, src))),
        "new_expression" => rhs
            .child_by_field_name("constructor")
            .map(|t| strip_type_arguments(node_text(t, src))),
        "struct_expression" => rhs
            .child_by_field_name("name")
            .map(|t| strip_type_arguments(node_text(t, src))),
        "call_expression" | "call" => {
            let fn_text = rhs
                .child_by_field_name("function")
                .map(|f| node_text(f, src).trim())?;
            if let Some((prefix, _)) = fn_text.rsplit_once("::") {
                let ty = strip_type_arguments(prefix);
                if ty.chars().next().is_some_and(|c| c.is_uppercase()) {
                    return Some(ty);
                }
            } else if fn_text.chars().next().is_some_and(|c| c.is_uppercase()) {
                return Some(strip_type_arguments(fn_text));
            }
            None
        }
        _ => None,
    }
    .filter(|s| !s.is_empty())
}

fn resolve_receiver_type_hint(
    recv: &str,
    enclosing_type: Option<&str>,
    locals: &LocalVarMap,
    imports: &[ParsedImport],
) -> Option<String> {
    let base = recv.trim().trim_start_matches('&');
    if base == "this" || base == "self" {
        return enclosing_type.map(|s| s.to_string());
    }
    let root_ident = base.split('.').next().unwrap_or(base).trim();
    if let Some((_, _, Some(ty))) = locals.get(root_ident) {
        if base == root_ident {
            return Some(ty.clone());
        }
    }
    if root_ident
        .chars()
        .next()
        .is_some_and(|c| c.is_uppercase())
    {
        return Some(strip_type_arguments(base));
    }
    if imports
        .iter()
        .any(|i| i.alias.as_deref() == Some(root_ident) || i.imported_name == root_ident)
    {
        return Some(root_ident.to_string());
    }
    None
}

pub fn scan_file_refs(
    rel_path: &Path,
    content: &str,
    target_names: &[&str],
) -> Vec<ParsedRef> {
    if target_names.is_empty() {
        return Vec::new();
    }
    let Some((lang, prepared)) = prepare_source_for_parse(rel_path, content) else {
        return Vec::new();
    };
    let Some(tree) = parse_tree(lang, &prepared) else {
        return Vec::new();
    };
    let targets: HashSet<&str> = target_names.iter().copied().collect();
    let src = prepared.as_bytes();
    let lines: Vec<&str> = content.lines().collect();
    let mut out = Vec::new();
    let skel = parse_file_skeleton(rel_path, content);
    let imports = skel.as_ref().map(|s| s.imports.as_slice()).unwrap_or(&[]);

    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if node.child_count() == 0 && is_ident_node_kind(node.kind()) && !is_non_navigable_node(node)
        {
            let tok = node_text(node, src).trim();
            if targets.contains(tok) {
                let pos = node.start_position();
                let line_1 = pos.row as u32 + 1;
                let line_str = lines.get(pos.row).copied().unwrap_or("");
                let col_1 = byte_col_to_char_col_1based(line_str, pos.column);
                let is_decl = is_declaration_name_node(node);
                let (ckind, recv_expr, qual_prefix, _) =
                    classify_cursor_usage(node, lang, src, tok, is_decl);
                let ref_kind = match ckind {
                    NavCursorKind::DeclarationName => RefKind::Definition,
                    NavCursorKind::ImportPath => RefKind::Import,
                    NavCursorKind::SuperOrInterface => RefKind::Inheritance,
                    NavCursorKind::MethodCall => RefKind::Call,
                    NavCursorKind::TypeRef => RefKind::TypeRef,
                    _ => RefKind::Usage,
                };
                let (enclosing_type, enclosing_callable, locals) =
                    collect_enclosing_scope_and_locals(node, lang, src, &lines);
                let receiver_type = recv_expr
                    .as_deref()
                    .and_then(|r| {
                        resolve_receiver_type_hint(r, enclosing_type.as_deref(), &locals, imports)
                    })
                    .or_else(|| qual_prefix.as_deref().map(strip_type_arguments));
                let enclosing_symbol = match (enclosing_type, enclosing_callable) {
                    (Some(t), Some(f)) => Some(format!("{t}.{f}")),
                    (Some(t), None) => Some(t),
                    (None, Some(f)) => Some(f),
                    (None, None) => None,
                };
                out.push(ParsedRef {
                    name: tok.to_string(),
                    ref_kind,
                    line: line_1,
                    col: col_1,
                    receiver_type,
                    enclosing_symbol,
                    line_preview: compact_ws(line_str, 140),
                });
            }
        } else {
            let mut cursor = node.walk();
            let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
            for ch in children.into_iter().rev() {
                stack.push(ch);
            }
        }
    }
    out
}
