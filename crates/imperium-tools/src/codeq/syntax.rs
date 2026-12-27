//! What tree-sitter says about one file: its definitions, the calls in it and where a name is
//! mentioned. Everything is matched by name, so it is a heuristic.

use std::path::Path;
use std::time::{Duration, Instant};

use tree_sitter::{Node, ParseOptions, Parser};

/// The longest one file may take to parse.
const PARSE_LIMIT: Duration = Duration::from_secs(1);

/// A language the syntax backend reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Rust,
    TypeScript,
    Python,
    Go,
}

impl Lang {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Lang::Rust => "rust",
            Lang::TypeScript => "typescript",
            Lang::Python => "python",
            Lang::Go => "go",
        }
    }

    /// The language a `lang` argument names.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "rust" | "rs" => Some(Lang::Rust),
            "typescript" | "ts" | "tsx" | "javascript" | "js" => Some(Lang::TypeScript),
            "python" | "py" => Some(Lang::Python),
            "go" | "golang" => Some(Lang::Go),
            _ => None,
        }
    }

    #[must_use]
    pub fn of_path(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "rs" => Some(Lang::Rust),
            "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => Some(Lang::TypeScript),
            "py" | "pyi" => Some(Lang::Python),
            "go" => Some(Lang::Go),
            _ => None,
        }
    }

    fn grammar(self, path: &Path) -> tree_sitter::Language {
        match self {
            Lang::Rust => tree_sitter_rust::LANGUAGE.into(),
            Lang::Python => tree_sitter_python::LANGUAGE.into(),
            Lang::Go => tree_sitter_go::LANGUAGE.into(),
            Lang::TypeScript => {
                let plain = path
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| matches!(extension, "ts" | "mts" | "cts"));
                if plain {
                    tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
                } else {
                    tree_sitter_typescript::LANGUAGE_TSX.into()
                }
            }
        }
    }
}

/// A place in a file: a zero-based line and byte column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Point {
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Clone)]
pub struct Def {
    pub name: String,
    /// Where its name is written.
    pub at: Point,
    /// The last line of the whole definition.
    pub end_line: usize,
    pub is_test: bool,
}

#[derive(Debug, Clone)]
pub struct Call {
    pub name: String,
    pub at: Point,
    /// The innermost definition the call sits in ([`FileSyntax::defs`]).
    pub within: Option<usize>,
}

#[derive(Debug, Default)]
pub struct FileSyntax {
    pub defs: Vec<Def>,
    pub calls: Vec<Call>,
    /// Mentions of the wanted name, its own definitions left out.
    pub mentions: Vec<Point>,
    /// Where a type declares that it implements or extends the wanted name.
    pub implementers: Vec<(String, Point)>,
}

impl FileSyntax {
    /// Whether the innermost definition around `line` is a test.
    #[must_use]
    pub fn test_at(&self, line: usize) -> bool {
        self.defs
            .iter()
            .filter(|def| def.at.line <= line && line <= def.end_line)
            .max_by_key(|def| def.at)
            .is_some_and(|def| def.is_test)
    }
}

fn point(node: Node<'_>) -> Point {
    let start = node.start_position();
    Point {
        line: start.row,
        column: start.column,
    }
}

fn text<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    source.get(node.byte_range()).unwrap_or_default()
}

fn children<'tree>(node: Node<'tree>) -> Vec<Node<'tree>> {
    let mut cursor = node.walk();
    node.children(&mut cursor).collect()
}

/// Parses `source`, or `None` when it takes too long or the grammar cannot be used.
#[must_use]
pub fn analyze(lang: Lang, path: &Path, source: &str, wanted: &str) -> Option<FileSyntax> {
    let mut parser = Parser::new();
    parser.set_language(&lang.grammar(path)).ok()?;
    let started = Instant::now();
    let bytes = source.as_bytes();
    let mut late = |_: &tree_sitter::ParseState| started.elapsed() > PARSE_LIMIT;
    let tree = parser.parse_with_options(
        &mut |offset, _| bytes.get(offset..).unwrap_or_default(),
        None,
        Some(ParseOptions::new().progress_callback(&mut late)),
    )?;

    let file = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let test_file = match lang {
        Lang::Rust => path.components().any(|part| part.as_os_str() == "tests"),
        Lang::Go => file.ends_with("_test.go"),
        Lang::Python => file.starts_with("test_") || file.ends_with("_test.py"),
        Lang::TypeScript => file.contains(".test.") || file.contains(".spec."),
    };
    let mut found = FileSyntax::default();
    // An explicit stack: a deeply nested file must not overflow the thread.
    let mut stack = vec![(tree.root_node(), None::<usize>)];
    while let Some((node, mut within)) = stack.pop() {
        if let Some((name_node, name)) = definition(lang, node, source) {
            let is_test = match lang {
                Lang::Rust => rust_test(node, source) || test_file,
                Lang::Go => {
                    test_file
                        && ["Test", "Benchmark", "Fuzz"]
                            .iter()
                            .any(|prefix| name.starts_with(prefix))
                }
                Lang::Python => name.starts_with("test") || name.starts_with("Test"),
                Lang::TypeScript => test_file || name_node.kind() == "string",
            };
            within = Some(found.defs.len());
            found.defs.push(Def {
                name,
                at: point(name_node),
                end_line: node.end_position().row,
                is_test,
            });
        }
        if let Some(name_node) = called(lang, node, source) {
            found.calls.push(Call {
                name: text(name_node, source).to_owned(),
                at: point(name_node),
                within,
            });
        }
        if node.kind().ends_with("identifier") && text(node, source) == wanted {
            let at = point(node);
            if !found
                .defs
                .iter()
                .any(|def| def.at == at && def.name == wanted)
            {
                found.mentions.push(at);
            }
        }
        implementer(lang, node, source, wanted, &mut found.implementers);
        stack.extend(
            children(node)
                .into_iter()
                .rev()
                .map(|child| (child, within)),
        );
    }
    Some(found)
}

/// The name node and name of the definition `node` is.
fn definition<'tree>(lang: Lang, node: Node<'tree>, source: &str) -> Option<(Node<'tree>, String)> {
    let kind = node.kind();
    let named = match lang {
        Lang::Rust => matches!(
            kind,
            "function_item"
                | "function_signature_item"
                | "struct_item"
                | "enum_item"
                | "union_item"
                | "trait_item"
                | "type_item"
                | "const_item"
                | "static_item"
                | "mod_item"
                | "macro_definition"
        ),
        Lang::Python => matches!(kind, "function_definition" | "class_definition"),
        Lang::Go => matches!(
            kind,
            "function_declaration" | "method_declaration" | "type_spec" | "const_spec" | "var_spec"
        ),
        Lang::TypeScript => {
            // `it("…", () => {})` is a test with a string for its name.
            if kind == "call_expression" {
                let function = node.child_by_field_name("function")?;
                if !matches!(text(function, source), "it" | "test") {
                    return None;
                }
                let arguments = node.child_by_field_name("arguments")?;
                let first = arguments.named_child(0)?;
                return (first.kind() == "string").then(|| (first, text(first, source).to_owned()));
            }
            if kind == "variable_declarator" {
                let value = node.child_by_field_name("value")?;
                matches!(value.kind(), "arrow_function" | "function_expression")
            } else {
                matches!(
                    kind,
                    "function_declaration"
                        | "generator_function_declaration"
                        | "class_declaration"
                        | "abstract_class_declaration"
                        | "interface_declaration"
                        | "type_alias_declaration"
                        | "enum_declaration"
                        | "method_definition"
                        | "method_signature"
                )
            }
        }
    };
    if !named {
        return None;
    }
    let name = node.child_by_field_name("name")?;
    Some((name, text(name, source).to_owned()))
}

/// Whether an attribute above a Rust item marks a test.
fn rust_test(node: Node<'_>, source: &str) -> bool {
    let mut above = node.prev_named_sibling();
    while let Some(sibling) = above {
        match sibling.kind() {
            "attribute_item" => {
                let attribute = text(sibling, source);
                if attribute.contains("test]") || attribute.contains("::test") {
                    return true;
                }
            }
            "line_comment" | "block_comment" => {}
            _ => break,
        }
        above = sibling.prev_named_sibling();
    }
    false
}

/// The name node of what `node` calls.
fn called<'tree>(lang: Lang, node: Node<'tree>, source: &str) -> Option<Node<'tree>> {
    // Inside a Rust macro the calls are only tokens: a name followed by a parenthesised group.
    if lang == Lang::Rust && node.kind() == "identifier" {
        let inside_macro = node
            .parent()
            .is_some_and(|parent| parent.kind() == "token_tree");
        let group = node
            .next_sibling()
            .is_some_and(|next| next.kind() == "token_tree" && text(next, source).starts_with('('));
        return (inside_macro && group).then_some(node);
    }
    let mut target = match (lang, node.kind()) {
        (Lang::Python, "call") | (_, "call_expression") => node.child_by_field_name("function")?,
        (Lang::TypeScript, "new_expression") => node.child_by_field_name("constructor")?,
        (Lang::Rust, "macro_invocation") => node.child_by_field_name("macro")?,
        _ => return None,
    };
    loop {
        let field = match target.kind() {
            "generic_function" => "function",
            "field_expression" | "selector_expression" => "field",
            "scoped_identifier" => "name",
            "member_expression" => "property",
            "attribute" => "attribute",
            _ => break,
        };
        target = target.child_by_field_name(field)?;
    }
    target.kind().ends_with("identifier").then_some(target)
}

/// The last plain name in a type such as `a::B<C>`.
fn base_name<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    let whole = text(node, source);
    let head = whole.split(['<', '[', '(']).next().unwrap_or(whole);
    head.rsplit(['.', ':']).next().unwrap_or(head).trim()
}

fn implementer(
    lang: Lang,
    node: Node<'_>,
    source: &str,
    wanted: &str,
    found: &mut Vec<(String, Point)>,
) {
    match (lang, node.kind()) {
        (Lang::Rust, "impl_item") => {
            let (Some(of), Some(on)) = (
                node.child_by_field_name("trait"),
                node.child_by_field_name("type"),
            ) else {
                return;
            };
            if base_name(of, source) == wanted {
                found.push((base_name(on, source).to_owned(), point(on)));
            }
        }
        (Lang::Python, "class_definition") => {
            let (Some(name), Some(bases)) = (
                node.child_by_field_name("name"),
                node.child_by_field_name("superclasses"),
            ) else {
                return;
            };
            if children(bases)
                .into_iter()
                .any(|base| base.is_named() && base_name(base, source) == wanted)
            {
                found.push((text(name, source).to_owned(), point(name)));
            }
        }
        (Lang::TypeScript, "class_declaration" | "abstract_class_declaration") => {
            let Some(name) = node.child_by_field_name("name") else {
                return;
            };
            let heritage = children(node)
                .into_iter()
                .filter(|child| child.kind() == "class_heritage")
                .flat_map(children)
                .flat_map(children)
                .any(|base| base.is_named() && base_name(base, source) == wanted);
            if heritage {
                found.push((text(name, source).to_owned(), point(name)));
            }
        }
        _ => {}
    }
}
