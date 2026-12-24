//! A syntax-level symbol index (tree-sitter) behind go to definition. Nothing from the reviewed
//! repository is executed, and no build or package restore is needed.
//!
//! It is not a compiler: names are ranked by scope, receiver type, imports and usage shape, and
//! the caller shows a list when that does not single out one definition.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use tree_sitter::{Language, Node, Parser};

use super::{NavError, repo};

const MAX_FILE_BYTES: usize = 1024 * 1024;
const MAX_CANDIDATES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    CSharp,
    TypeScript,
    Tsx,
    Python,
    Css,
}

impl Lang {
    pub fn of(path: &str) -> Option<Lang> {
        let lower = path.to_ascii_lowercase();
        if lower.ends_with(".min.js") || lower.ends_with(".min.css") {
            return None;
        }
        Some(match lower.rsplit_once('.')?.1 {
            "cs" => Lang::CSharp,
            "ts" | "mts" | "cts" => Lang::TypeScript,
            "tsx" | "js" | "jsx" | "mjs" | "cjs" => Lang::Tsx,
            "py" => Lang::Python,
            "css" | "scss" => Lang::Css,
            _ => return None,
        })
    }

    fn grammar(self) -> Language {
        match self {
            Lang::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
            Lang::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Lang::Python => tree_sitter_python::LANGUAGE.into(),
            Lang::Css => tree_sitter_css::LANGUAGE.into(),
        }
    }

    fn scripting(self) -> bool {
        matches!(self, Lang::TypeScript | Lang::Tsx)
    }

    /// Whether code in `self` can refer to a symbol declared in `other`.
    fn sees(self, other: Lang) -> bool {
        self == other || (self.scripting() && (other.scripting() || other == Lang::Css))
    }
}

/// Git pathspecs for the files that can mention a symbol used in `path`.
pub fn related_files(path: &str) -> Vec<String> {
    let exts: &[&str] = match Lang::of(path) {
        Some(Lang::CSharp) => &["cs", "cshtml", "razor"],
        Some(Lang::TypeScript | Lang::Tsx) => &["ts", "tsx", "js", "jsx", "mjs", "cjs"],
        Some(Lang::Python) => &["py"],
        Some(Lang::Css) => &["css", "scss", "tsx", "jsx", "ts", "js", "html", "cshtml", "razor"],
        None => return path.rsplit_once('.').map(|(_, e)| vec![format!("*.{e}")]).unwrap_or_default(),
    };
    exts.iter().map(|e| format!("*.{e}")).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Type,
    Method,
    Member,
    /// A variable or parameter, visible only within its scope.
    Local,
    Style,
    /// `ty` holds the module; only used to rank other candidates.
    Import,
}

#[derive(Debug, Clone)]
pub struct Symbol {
    pub name: String,
    pub kind: Kind,
    /// 1-based.
    pub line: u32,
    /// 0-based, in characters.
    pub col: u32,
    /// Enclosing type.
    container: Option<String>,
    /// Declared (or obviously inferred) type.
    ty: Option<String>,
    /// First and last line where a local is visible, or that a type spans.
    scope: (u32, u32),
    /// The type a C# extension method applies to.
    extends: Option<String>,
}

struct Scope<'a> {
    node: Node<'a>,
    container: Option<String>,
    range: (u32, u32),
    in_function: bool,
}

struct Collector<'s> {
    src: &'s str,
    lines: Vec<&'s str>,
    out: Vec<Symbol>,
}

fn simple_type(text: &str) -> Option<String> {
    let t = text.trim().trim_start_matches(':').trim();
    let t = t.split(['<', '?', '[', ' ', '|', '(']).next()?;
    let t = t.rsplit('.').next()?;
    (!t.is_empty() && !matches!(t, "var" | "dynamic" | "any" | "unknown")).then(|| t.to_string())
}

impl Collector<'_> {
    fn text(&self, n: Node) -> &str {
        &self.src[n.byte_range()]
    }

    fn add(&mut self, name: Node, kind: Kind, ty: Option<String>, sc: &Scope, scope: (u32, u32)) {
        let p = name.start_position();
        let col = self.lines.get(p.row).and_then(|l| l.get(..p.column)).map_or(p.column, |s| s.chars().count());
        let text = self.text(name).to_string();
        self.out.push(Symbol { name: text, kind, line: p.row as u32 + 1, col: col as u32, container: sc.container.clone(), ty, scope, extends: None });
    }

    fn extended_type(&self, method: Node) -> Option<String> {
        let first = method.child_by_field_name("parameters")?.named_child(0)?;
        let mut c = first.walk();
        let is_this = first.children(&mut c).any(|m| self.text(m) == "this");
        if is_this { self.type_of(first, "type") } else { None }
    }

    fn type_of(&self, n: Node, field: &str) -> Option<String> {
        n.child_by_field_name(field).and_then(|t| simple_type(self.text(t)))
    }

    /// The type named by a `new X()` initializer.
    fn created_type(&self, n: Node) -> Option<String> {
        let mut c = n.walk();
        for child in n.named_children(&mut c) {
            match child.kind() {
                "object_creation_expression" => return self.type_of(child, "type"),
                "new_expression" => return self.type_of(child, "constructor"),
                "equals_value_clause" | "await_expression" => return self.created_type(child),
                _ => {}
            }
        }
        None
    }

    fn binding<'a>(&mut self, pattern: Node<'a>, kind: Kind, ty: Option<String>, sc: &Scope) {
        match pattern.kind() {
            "identifier" | "shorthand_property_identifier_pattern" | "property_identifier" => {
                self.add(pattern, kind, ty, sc, sc.range)
            }
            "object_pattern" | "array_pattern" | "rest_pattern" | "pattern_list" | "tuple_pattern" => {
                let mut c = pattern.walk();
                for child in pattern.named_children(&mut c) {
                    self.binding(child, kind, None, sc);
                }
            }
            "pair_pattern" => {
                if let Some(v) = pattern.child_by_field_name("value") {
                    self.binding(v, kind, None, sc);
                }
            }
            "assignment_pattern" | "object_assignment_pattern" => {
                if let Some(l) = pattern.child_by_field_name("left") {
                    self.binding(l, kind, None, sc);
                }
            }
            _ => {}
        }
    }

    fn visit_csharp<'a>(&mut self, n: Node<'a>, sc: &Scope<'a>) {
        let name = n.child_by_field_name("name");
        let var_kind = if sc.in_function { Kind::Local } else { Kind::Member };
        match n.kind() {
            "class_declaration" | "interface_declaration" | "struct_declaration" | "record_declaration"
            | "enum_declaration" | "delegate_declaration" => {
                if let Some(name) = name {
                    self.add(name, Kind::Type, None, sc, lines_of(n));
                }
            }
            "method_declaration" | "local_function_statement" | "constructor_declaration" => {
                if let Some(name) = name {
                    let ty = self.type_of(n, "returns").or_else(|| self.type_of(n, "type"));
                    self.add(name, Kind::Method, ty, sc, sc.range);
                    let extends = self.extended_type(n);
                    if let Some(added) = self.out.last_mut() {
                        added.extends = extends;
                    }
                }
            }
            "property_declaration" | "enum_member_declaration" | "event_declaration" => {
                if let Some(name) = name {
                    self.add(name, Kind::Member, self.type_of(n, "type"), sc, sc.range);
                }
            }
            "variable_declaration" => {
                let declared = self.type_of(n, "type");
                let mut c = n.walk();
                for d in n.named_children(&mut c).filter(|d| d.kind() == "variable_declarator") {
                    if let Some(name) = d.child_by_field_name("name") {
                        let ty = declared.clone().or_else(|| self.created_type(d));
                        self.add(name, var_kind, ty, sc, sc.range);
                    }
                }
            }
            // parameters of a type (primary constructor) are visible throughout the type
            "parameter" | "declaration_expression" => {
                if let Some(name) = name {
                    self.add(name, Kind::Local, self.type_of(n, "type"), sc, sc.range);
                }
            }
            "foreach_statement" => {
                if let Some(left) = n.child_by_field_name("left") {
                    let inner = Scope { node: n, container: sc.container.clone(), range: lines_of(n), in_function: true };
                    self.binding(left, Kind::Local, self.type_of(n, "type"), &inner);
                }
            }
            _ => {}
        }
    }

    fn visit_script<'a>(&mut self, n: Node<'a>, sc: &Scope<'a>) {
        let name = n.child_by_field_name("name");
        match n.kind() {
            "class_declaration" | "abstract_class_declaration" | "interface_declaration"
            | "type_alias_declaration" | "enum_declaration" | "class" => {
                if let Some(name) = name {
                    self.add(name, Kind::Type, None, sc, lines_of(n));
                }
            }
            "function_declaration" | "generator_function_declaration" | "method_definition"
            | "method_signature" | "abstract_method_signature" | "function_signature" => {
                if let Some(name) = name {
                    self.add(name, Kind::Method, self.type_of(n, "return_type"), sc, sc.range);
                }
            }
            "public_field_definition" | "property_signature" => {
                if let Some(name) = name {
                    self.add(name, Kind::Member, self.type_of(n, "type"), sc, sc.range);
                }
            }
            "variable_declarator" => {
                let Some(name) = name else { return };
                let function = n
                    .child_by_field_name("value")
                    .is_some_and(|v| matches!(v.kind(), "arrow_function" | "function_expression"));
                let kind = if sc.in_function {
                    Kind::Local
                } else if function {
                    Kind::Method
                } else {
                    Kind::Member
                };
                let ty = self.type_of(n, "type").or_else(|| self.created_type(n));
                self.binding(name, kind, ty, sc);
            }
            "required_parameter" | "optional_parameter" => {
                let Some(pattern) = n.child_by_field_name("pattern") else { return };
                let mut c = n.walk();
                // `constructor(private x: Foo)` declares a member
                let property = n.children(&mut c).any(|m| matches!(m.kind(), "accessibility_modifier" | "readonly"));
                let kind = if property { Kind::Member } else { Kind::Local };
                self.binding(pattern, kind, self.type_of(n, "type"), sc);
            }
            "arrow_function" => {
                if let Some(p) = n.child_by_field_name("parameter") {
                    let inner = Scope { node: n, container: sc.container.clone(), range: lines_of(n), in_function: true };
                    self.binding(p, Kind::Local, None, &inner);
                }
            }
            "import_statement" => {
                let Some(source) = n.child_by_field_name("source") else { return };
                let module = self.text(source).trim_matches(['"', '\'']).to_string();
                let mut todo = vec![n];
                while let Some(node) = todo.pop() {
                    match node.kind() {
                        "identifier" => self.add(node, Kind::Import, Some(module.clone()), sc, sc.range),
                        _ => {
                            let mut c = node.walk();
                            todo.extend(node.named_children(&mut c));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn visit_python<'a>(&mut self, n: Node<'a>, sc: &Scope<'a>) {
        let name = n.child_by_field_name("name");
        match n.kind() {
            "class_definition" => {
                if let Some(name) = name {
                    self.add(name, Kind::Type, None, sc, lines_of(n));
                }
            }
            "function_definition" => {
                if let Some(name) = name {
                    self.add(name, Kind::Method, self.type_of(n, "return_type"), sc, sc.range);
                }
            }
            "assignment" => {
                let Some(left) = n.child_by_field_name("left") else { return };
                let ty = self.type_of(n, "type").or_else(|| {
                    let right = n.child_by_field_name("right").filter(|r| r.kind() == "call")?;
                    self.type_of(right, "function").filter(|t| t.starts_with(char::is_uppercase))
                });
                if left.kind() == "attribute" {
                    let own = left.child_by_field_name("object").is_some_and(|o| self.text(o) == "self");
                    if let Some(attr) = left.child_by_field_name("attribute").filter(|_| own) {
                        self.add(attr, Kind::Member, ty, sc, sc.range);
                    }
                } else {
                    let kind = if sc.in_function { Kind::Local } else { Kind::Member };
                    self.binding(left, kind, ty, sc);
                }
            }
            "parameters" => {
                let mut c = n.walk();
                for p in n.named_children(&mut c) {
                    let ident = match p.kind() {
                        "identifier" => Some(p),
                        "default_parameter" | "typed_default_parameter" => p.child_by_field_name("name"),
                        "typed_parameter" => p.named_child(0),
                        _ => None,
                    };
                    if let Some(i) = ident.filter(|i| i.kind() == "identifier") {
                        self.add(i, Kind::Local, self.type_of(p, "type"), sc, sc.range);
                    }
                }
            }
            _ => {}
        }
    }

    fn visit_css<'a>(&mut self, n: Node<'a>, sc: &Scope<'a>) {
        let named = matches!(n.kind(), "class_name" | "id_name" | "keyframes_name")
            || (n.kind() == "property_name" && self.text(n).starts_with("--"));
        if named && n.parent().is_none_or(|p| p.kind() != "pseudo_class_selector") {
            self.add(n, Kind::Style, None, sc, sc.range);
        }
    }

    fn walk(&mut self, root: Node, lang: Lang) {
        let mut todo = vec![Scope { node: root, container: None, range: lines_of(root), in_function: false }];
        while let Some(sc) = todo.pop() {
            let n = sc.node;
            let kind = n.kind();
            let function = matches!(
                kind,
                "method_declaration" | "constructor_declaration" | "local_function_statement" | "lambda_expression"
                    | "accessor_declaration" | "function_declaration" | "generator_function_declaration"
                    | "method_definition" | "arrow_function" | "function_expression" | "function_definition"
            );
            let ty = matches!(
                kind,
                "class_declaration" | "interface_declaration" | "struct_declaration" | "record_declaration"
                    | "enum_declaration" | "abstract_class_declaration" | "class_definition"
            );
            // parameters belong to the scope of the function they are declared on
            let inner = Scope {
                node: n,
                container: if ty {
                    n.child_by_field_name("name").map(|x| self.text(x).to_string())
                } else {
                    sc.container.clone()
                },
                range: if function || ty { lines_of(n) } else { sc.range },
                in_function: function || (sc.in_function && !ty),
            };
            // the function's own name is declared outside it
            let at = if function || ty { &sc } else { &inner };
            match lang {
                Lang::CSharp => self.visit_csharp(n, at),
                Lang::TypeScript | Lang::Tsx => self.visit_script(n, at),
                Lang::Python => self.visit_python(n, at),
                Lang::Css => self.visit_css(n, at),
            }
            let mut c = n.walk();
            let children: Vec<Node> = n.named_children(&mut c).collect();
            for child in children.into_iter().rev() {
                todo.push(Scope { node: child, container: inner.container.clone(), range: inner.range, in_function: inner.in_function });
            }
        }
    }
}

fn lines_of(n: Node) -> (u32, u32) {
    (n.start_position().row as u32 + 1, n.end_position().row as u32 + 1)
}

fn parse(lang: Lang, src: &str) -> Vec<Symbol> {
    let mut parser = Parser::new();
    if src.len() > MAX_FILE_BYTES || parser.set_language(&lang.grammar()).is_err() {
        return Vec::new();
    }
    let Some(tree) = parser.parse(src, None) else { return Vec::new() };
    let mut c = Collector { src, lines: src.lines().collect(), out: Vec::new() };
    c.walk(tree.root_node(), lang);
    c.out
}

struct File {
    path: String,
    lang: Lang,
    symbols: Arc<Vec<Symbol>>,
}

#[derive(Default)]
pub struct Index {
    files: Vec<File>,
    by_name: HashMap<String, Vec<(u32, u32)>>,
}

/// A candidate definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definition {
    pub path: String,
    pub line: u32,
    pub col: u32,
    /// Enclosing type, when there is one.
    pub container: Option<String>,
}

/// Where the lookup happens.
pub struct Usage<'a> {
    pub path: &'a str,
    /// 1-based.
    pub line: u32,
    /// Character column of the identifier.
    pub col: u32,
    pub text: &'a str,
}

/// The repository path (without extension) a relative import in `from` points at.
fn resolve_module(from: &str, module: &str) -> Option<String> {
    if !module.starts_with('.') {
        return None;
    }
    let mut parts: Vec<&str> = from.split('/').collect();
    parts.pop();
    for p in module.split('/') {
        match p {
            "." | "" => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p),
        }
    }
    Some(parts.join("/"))
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// The identifier at `col`; in styles and class strings `-` is part of the name.
pub fn word_at(text: &str, col: u32, hyphens: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let ok = |c: char| is_word(c) || (hyphens && c == '-');
    let mut a = (col as usize).min(chars.len());
    while a > 0 && ok(chars[a - 1]) {
        a -= 1;
    }
    let mut b = (col as usize).min(chars.len());
    while b < chars.len() && ok(chars[b]) {
        b += 1;
    }
    chars[a..b].iter().collect()
}

impl Index {
    /// Build from `(path, symbols)` pairs.
    fn from_files(files: Vec<File>) -> Index {
        let mut by_name: HashMap<String, Vec<(u32, u32)>> = HashMap::new();
        for (f, file) in files.iter().enumerate() {
            for (s, sym) in file.symbols.iter().enumerate() {
                by_name.entry(sym.name.clone()).or_default().push((f as u32, s as u32));
            }
        }
        Index { files, by_name }
    }

    /// Index in-memory sources.
    pub fn from_sources(sources: Vec<(String, String)>) -> Index {
        let files = sources
            .into_iter()
            .filter_map(|(path, text)| {
                let lang = Lang::of(&path)?;
                Some(File { symbols: Arc::new(parse(lang, &text)), path, lang })
            })
            .collect();
        Index::from_files(files)
    }

    fn get(&self, id: (u32, u32)) -> (&File, &Symbol) {
        let f = &self.files[id.0 as usize];
        (f, &f.symbols[id.1 as usize])
    }

    /// The type whose body contains `line`.
    fn enclosing_type(&self, path: &str, line: u32) -> Option<&str> {
        let f = self.files.iter().find(|f| f.path == path)?;
        f.symbols
            .iter()
            .filter(|s| s.kind == Kind::Type && s.scope.0 <= line && line <= s.scope.1)
            .min_by_key(|s| s.scope.1 - s.scope.0)
            .map(|s| s.name.as_str())
    }

    /// The type of the expression `name` as used at `u`.
    fn receiver_type(&self, name: &str, u: &Usage) -> Option<String> {
        if matches!(name, "this" | "self" | "base") {
            return self.enclosing_type(u.path, u.line).map(str::to_string);
        }
        let enclosing = self.enclosing_type(u.path, u.line);
        let ids = self.by_name.get(name)?;
        if let Some(ty) = ids
            .iter()
            .map(|&i| self.get(i))
            .filter(|(f, s)| {
                f.path == u.path
                    && match s.kind {
                        Kind::Local => s.scope.0 <= u.line && u.line <= s.scope.1,
                        Kind::Member => s.container.as_deref() == enclosing,
                        _ => false,
                    }
            })
            .max_by_key(|(_, s)| (s.kind == Kind::Local, s.line))
            .and_then(|(_, s)| s.ty.clone())
        {
            return Some(ty);
        }
        if ids.iter().any(|&i| self.get(i).1.kind == Kind::Type) {
            return Some(name.to_string()); // static access
        }
        let mut types = ids.iter().map(|&i| self.get(i).1).filter(|s| s.kind == Kind::Member).filter_map(|s| s.ty.clone());
        let first = types.next()?;
        types.all(|t| t == first).then_some(first)
    }

    /// Definitions for the identifier at `u`, best first. The flag says the first one is
    /// clearly better than the rest.
    pub fn lookup(&self, u: &Usage) -> (Vec<Definition>, bool) {
        let Some(lang) = Lang::of(u.path) else { return (Vec::new(), false) };
        let mut name = word_at(u.text, u.col, lang == Lang::Css);
        // `className="btn-primary"` refers to a hyphenated style
        let wide = word_at(u.text, u.col, true);
        if lang.scripting() && wide != name && self.by_name.contains_key(&wide) {
            name = wide;
        }
        let Some(ids) = self.by_name.get(&name) else { return (Vec::new(), false) };

        let chars: Vec<char> = u.text.chars().collect();
        let mut start = (u.col as usize).min(chars.len());
        while start > 0 && is_word(chars[start - 1]) {
            start -= 1;
        }
        let before: String = chars[..start].iter().collect();
        let after: String = chars[start..].iter().skip_while(|c| is_word(**c)).collect();
        let before = before.trim_end();
        let dotted = before.ends_with('.');
        // the expression before the dot, e.g. `fixture.store` (empty after a call or a line break)
        let chain: Vec<String> = if dotted {
            let head = before.trim_end_matches(['.', '?', '!']);
            let tail: String = head.chars().rev().take_while(|c| is_word(*c) || matches!(c, '.' | '?' | '!')).collect();
            let tail: String = tail.chars().rev().collect();
            tail.split('.').map(|p| p.trim_matches(['?', '!']).to_string()).filter(|p| !p.is_empty()).collect()
        } else {
            Vec::new()
        };
        let receiver_type = self.chain_type(&chain, u);
        // Without a tie to the receiver, a member is probably a library's if the receiver is a
        // type this repository lacks, or is unnamed (a fluent chain).
        let external = dotted
            && match (&receiver_type, chain.last()) {
                (_, None) => true,
                (Some(t), _) => !self.declares(t),
                (None, Some(r)) => r.starts_with(char::is_uppercase) && !self.declares(r),
            };
        let created = before.ends_with("new");
        let called = after.trim_start().starts_with('(') || after.trim_start().starts_with('<');
        let enclosing = self.enclosing_type(u.path, u.line);
        let imported = self.imported_module(u.path, &name);
        let receiver_module = match &chain[..] {
            [single] => self.imported_module(u.path, single),
            _ => None,
        };
        let has_type = ids.iter().any(|&i| self.get(i).1.kind == Kind::Type);

        // (score, proximity, whether something ties it to this usage, definition)
        let mut ranked: Vec<(i32, i32, bool, Definition)> = ids
            .iter()
            .map(|&i| self.get(i))
            .filter(|(f, s)| {
                lang.sees(f.lang)
                    && match s.kind {
                        Kind::Import => false,
                        Kind::Local => !dotted && f.path == u.path && s.scope.0 <= u.line && u.line <= s.scope.1,
                        // constructors stay out of the way of the type itself
                        Kind::Method => !(has_type && s.container.as_deref() == Some(s.name.as_str())),
                        _ => true,
                    }
            })
            .map(|(f, s)| {
                let mut score = 0;
                let mut tied = false;
                if s.kind == Kind::Local {
                    score += 1000 - (u.line.abs_diff(s.line).min(200) as i32);
                }
                if receiver_type.is_some() && (s.container == receiver_type || s.extends == receiver_type) {
                    score += 500;
                    tied = true;
                }
                if !dotted && !created && s.container.as_deref() == enclosing && enclosing.is_some() {
                    score += 300;
                }
                let fits = match s.kind {
                    Kind::Type => created || (!dotted && !called && s.name.starts_with(char::is_uppercase)),
                    Kind::Method => called && !created,
                    Kind::Member => !called && !created,
                    _ => false,
                };
                if fits {
                    score += 100;
                }
                let from = |module: &Option<String>| {
                    module.as_deref().is_some_and(|m| {
                        let stem = f.path.rsplit_once('.').map_or(f.path.as_str(), |(s, _)| s);
                        stem == m || stem.strip_suffix("/index") == Some(m)
                    })
                };
                if from(&imported) || from(&receiver_module) {
                    score += 400;
                    tied = true;
                }
                if f.path == u.path {
                    score += 50;
                }
                if f.lang == Lang::Css && lang != Lang::Css {
                    score -= 10;
                }
                let near = f.path.split('/').zip(u.path.split('/')).take_while(|(a, b)| a == b).count() as i32;
                let def = Definition { path: f.path.clone(), line: s.line, col: s.col, container: s.container.clone() };
                (score, near, tied, def)
            })
            .collect();

        // Standing on a declaration means "show me the others" (interface and implementations).
        if ranked.len() > 1 {
            ranked.retain(|(.., d)| !(d.path == u.path && d.line == u.line));
        }
        ranked.sort_by(|a, b| (b.0, b.1, &a.3.path, a.3.line).cmp(&(a.0, a.1, &b.3.path, b.3.line)));
        // a same-named member of an unrelated library type is only a guess, even when it is alone
        let clear = ranked.first().is_some_and(|first| {
            (!external || first.2 || lang == Lang::Css) && ranked.get(1).is_none_or(|second| first.0 > second.0)
        });
        ranked.truncate(MAX_CANDIDATES);
        (ranked.into_iter().map(|r| r.3).collect(), clear)
    }

    /// The relative module `name` is imported from in `path`.
    fn imported_module(&self, path: &str, name: &str) -> Option<String> {
        let ids = self.by_name.get(name)?;
        let (_, import) = ids.iter().map(|&i| self.get(i)).find(|(f, s)| f.path == path && s.kind == Kind::Import)?;
        resolve_module(path, import.ty.as_deref()?)
    }

    fn declares(&self, name: &str) -> bool {
        self.by_name.get(name).is_some_and(|ids| ids.iter().any(|&i| self.get(i).1.kind == Kind::Type))
    }

    /// The type of a member chain such as `this.fixture.store`.
    fn chain_type(&self, chain: &[String], u: &Usage) -> Option<String> {
        let (first, rest) = chain.split_first()?;
        rest.iter().try_fold(self.receiver_type(first, u)?, |ty, member| {
            let ids = self.by_name.get(member)?;
            ids.iter()
                .map(|&i| self.get(i).1)
                .find(|s| s.kind == Kind::Member && s.container.as_deref() == Some(&ty))
                .and_then(|s| s.ty.clone())
        })
    }
}

type Cache<K, V> = LazyLock<Mutex<HashMap<K, V>>>;
/// Parsed symbols per blob, so that switching commits only parses what changed.
static BLOBS: Cache<(String, Lang), Arc<Vec<Symbol>>> = LazyLock::new(Default::default);
static COMMITS: Cache<(PathBuf, String), Arc<Index>> = LazyLock::new(Default::default);

/// The index of `commit`, read straight from the clone's object database.
pub fn for_commit(checkout: &Path, commit: &str) -> Result<Arc<Index>, NavError> {
    let key = (checkout.to_path_buf(), commit.to_string());
    // Held while building so that concurrent requests do the work once.
    let mut commits = COMMITS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(i) = commits.get(&key) {
        return Ok(i.clone());
    }
    let entries: Vec<(String, String, Lang)> = repo::tree(checkout, commit)?
        .into_iter()
        .filter_map(|(oid, path)| Lang::of(&path).map(|l| (oid, path, l)))
        .collect();
    let mut blobs = BLOBS.lock().unwrap_or_else(|e| e.into_inner());
    let mut missing: Vec<(String, Lang)> =
        entries.iter().map(|e| (e.0.clone(), e.2)).filter(|k| !blobs.contains_key(k)).collect();
    missing.sort_by(|a, b| a.0.cmp(&b.0));
    missing.dedup();
    let oids: Vec<&str> = missing.iter().map(|m| m.0.as_str()).collect();
    let sources = repo::read_blobs(checkout, &oids)?;
    let jobs: Vec<((String, Lang), Vec<u8>)> = missing.into_iter().zip(sources).collect();
    let threads = std::thread::available_parallelism().map_or(4, usize::from);
    std::thread::scope(|s| {
        let workers: Vec<_> = jobs
            .chunks(jobs.len().div_ceil(threads).max(1))
            .map(|chunk| {
                s.spawn(move || {
                    chunk
                        .iter()
                        .map(|(k, bytes)| (k.clone(), Arc::new(parse(k.1, &String::from_utf8_lossy(bytes)))))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for w in workers {
            blobs.extend(w.join().unwrap_or_default());
        }
    });
    let files = entries
        .into_iter()
        .map(|(oid, path, lang)| {
            let symbols = blobs.get(&(oid, lang)).cloned().unwrap_or_default();
            File { path, lang, symbols }
        })
        .collect();
    let index = Arc::new(Index::from_files(files));
    if commits.len() >= 4 {
        commits.clear();
    }
    commits.insert(key, index.clone());
    Ok(index)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(files: &[(&str, &str)]) -> Index {
        Index::from_sources(files.iter().map(|(p, t)| (p.to_string(), t.to_string())).collect())
    }

    /// Look up the first occurrence of `word` on the line of `path` containing `marker`.
    fn find(i: &Index, files: &[(&str, &str)], path: &str, marker: &str, word: &str) -> (Vec<(String, u32)>, bool) {
        let src = files.iter().find(|f| f.0 == path).unwrap().1;
        let (n, text) = src.lines().enumerate().find(|(_, l)| l.contains(marker)).unwrap();
        let col = text[..text.find(marker).unwrap() + marker.find(word).unwrap()].chars().count() as u32;
        let (defs, clear) = i.lookup(&Usage { path, line: n as u32 + 1, col, text });
        (defs.into_iter().map(|d| (d.path, d.line)).collect(), clear)
    }

    #[test]
    fn csharp_uses_the_receiver_type_and_reaches_implementations() {
        let files = [
            ("src/IStore.cs", "public interface IStore\n{\n    Task<Item> GetAsync(int id);\n}\n"),
            ("src/Store.cs", "public class Store : IStore\n{\n    public Task<Item> GetAsync(int id) => null;\n}\n"),
            ("src/Cache.cs", "public class Cache\n{\n    public Item GetAsync(int id) => null;\n}\n"),
            (
                "src/Api.cs",
                "public class Api(IStore store)\n{\n    private readonly Cache _cache = new();\n    public void Run(int id)\n    {\n        store.GetAsync(id);\n        _cache.GetAsync(id);\n        var made = new Store();\n        made.GetAsync(id);\n        HttpClient http = null;\n        http.GetAsync(id);\n    }\n}\n",
            ),
        ];
        let i = index(&files);
        let at = |marker, word| find(&i, &files, "src/Api.cs", marker, word);
        assert_eq!(at("store.GetAsync", "GetAsync"), (vec![("src/IStore.cs".into(), 3), ("src/Cache.cs".into(), 3), ("src/Store.cs".into(), 3)], true));
        assert_eq!(at("_cache.GetAsync", "GetAsync").0[0], ("src/Cache.cs".to_string(), 3));
        assert_eq!(at("made.GetAsync", "GetAsync").0[0], ("src/Store.cs".to_string(), 3));
        assert_eq!(at("new Store", "Store"), (vec![("src/Store.cs".into(), 1)], true));
        // a type the repository does not declare: offer the namesakes, don't jump
        assert!(!at("http.GetAsync", "GetAsync").1);
        assert_eq!(at("GetAsync(id)", "id"), (vec![("src/Api.cs".into(), 4)], true), "parameter in scope");
        let (implementations, clear) = find(&i, &files, "src/IStore.cs", "GetAsync(int", "GetAsync");
        assert_eq!(implementations.len(), 2);
        assert!(!clear);
    }

    #[test]
    fn typescript_follows_relative_imports_and_css_classes() {
        let files = [
            ("web/a/format.ts", "export const format = (x: number) => `${x}`;\n"),
            ("web/b/format.ts", "export function format(x: string) { return x }\n"),
            ("web/b/view.tsx", "import { format } from './format';\nexport const View = () => <div className=\"card-title\">{format('a')}</div>;\n"),
            ("web/b/view.css", ".card-title { color: var(--brand); }\n:root { --brand: red; }\n"),
        ];
        let i = index(&files);
        let at = |path, marker, word| find(&i, &files, path, marker, word);
        let (defs, clear) = at("web/b/view.tsx", "{format(", "format");
        assert_eq!((defs[0].clone(), clear), (("web/b/format.ts".to_string(), 1), true));
        assert_eq!(at("web/b/view.tsx", "card-title", "title"), (vec![("web/b/view.css".into(), 1)], true));
        assert_eq!(at("web/b/view.css", "var(--brand)", "brand"), (vec![("web/b/view.css".into(), 2)], true));
    }

    #[test]
    fn python_locals_and_self_members() {
        let files = [(
            "app/s.py",
            "class Service:\n    def __init__(self):\n        self.repo = Repo()\n\n    def run(self, key):\n        value = self.repo\n        return value, key\n",
        )];
        let i = index(&files);
        let at = |marker, word| find(&i, &files, "app/s.py", marker, word).0;
        assert_eq!(at("self.repo\n".trim_end(), "repo"), vec![("app/s.py".into(), 3)]);
        assert_eq!(at("return value", "value"), vec![("app/s.py".into(), 6)]);
        assert_eq!(at("return value, key", "key"), vec![("app/s.py".into(), 5)]);
    }
}
