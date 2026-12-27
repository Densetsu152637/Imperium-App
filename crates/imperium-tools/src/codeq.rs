//! The `codeq` tool: structural questions about code (where a name is defined, who calls it)
//! answered without reading whole files. A [`CodeBackend`] (a running language server) may
//! prove an answer; otherwise tree-sitter matches by name and the answer says it is heuristic.
//! It only reads: it parses the files at each call, keeps no index and starts nothing.

mod syntax;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use imperium_api::framing::ToolOutput;
use imperium_api::{
    ToolCheck, ToolContext, ToolFuture, ToolProvider, ToolSpec, parse_arguments, truncate_chars,
};
use serde::Deserialize;
use serde_json::json;

use crate::Workspace;
use crate::search::{Cancel, walker, withheld_by_rule};

pub use syntax::{Call, Def, FileSyntax, Lang, Point, analyze};

pub const NAME: &str = "codeq";
/// Most locations one answer lists.
pub const MAX_RESULTS: usize = 60;
const MAX_FILES: usize = 4000;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_TOTAL_BYTES: u64 = 48 * 1024 * 1024;
const TIME_LIMIT: Duration = Duration::from_secs(10);
const IMPACT_DEPTH: usize = 3;
const LINE_CHARS: usize = 160;
/// Rules that withhold a file from any of these also withhold it from `codeq`.
const READERS: [&str; 3] = [NAME, "read_file", "grep"];

const DESCRIPTION: &str = "Answers structural questions about Rust, TypeScript/JavaScript, \
Python and Go code: where a symbol is defined, its references, implementations, callers, \
callees, impact (callers up to 3 levels) and the tests among them. Use it instead of reading \
many files to follow code structure. For a plain text or name lookup prefer grep, which is \
cheaper. Each answer is labelled proven (a language server) or heuristic (syntax matched by \
name, which can miss or include unrelated symbols).";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Query {
    Definition,
    References,
    Implementations,
    Callers,
    Callees,
    Impact,
    Tests,
}

impl Query {
    fn name(self) -> &'static str {
        match self {
            Query::Definition => "definition",
            Query::References => "references",
            Query::Implementations => "implementations",
            Query::Callers => "callers",
            Query::Callees => "callees",
            Query::Impact => "impact",
            Query::Tests => "tests",
        }
    }
}

/// One location of an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    pub path: PathBuf,
    /// Zero-based line and byte column.
    pub at: Point,
    /// What is there, such as the enclosing function; may be empty.
    pub label: String,
}

/// What a backend is asked.
#[derive(Debug)]
pub struct CodeRequest<'a> {
    pub query: Query,
    pub lang: Lang,
    pub symbol: &'a str,
    /// Where syntax finds the symbol's definitions, all of them.
    pub definitions: &'a [Site],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerAnswer {
    /// Every location, complete, from the server.
    Proven(Vec<Site>),
    /// Why the server did not answer: absent, not running, untrusted, still indexing, …
    Unavailable(String),
}

pub type ServerFuture<'a> = Pin<Box<dyn Future<Output = ServerAnswer> + Send + 'a>>;

/// Proves answers. It must never start, install or restart anything.
pub trait CodeBackend: Send + Sync + std::fmt::Debug {
    fn answer<'a>(&'a self, request: CodeRequest<'a>) -> ServerFuture<'a>;
}

#[derive(Debug, Clone, Deserialize)]
struct Args {
    query: Query,
    symbol: String,
    #[serde(default)]
    lang: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

fn arguments_of(arguments: &str) -> Result<Args, String> {
    let args: Args = parse_arguments(arguments)?;
    if args.symbol.trim().is_empty() || args.symbol.len() > 200 {
        return Err("symbol must be a name of 1 to 200 bytes".into());
    }
    if let Some(lang) = &args.lang
        && Lang::from_name(lang).is_none()
    {
        return Err(format!(
            "unsupported language {lang:?}: use rust, typescript, python or go"
        ));
    }
    Ok(args)
}

struct Parsed {
    path: PathBuf,
    source: String,
    syntax: FileSyntax,
}

/// The files of one language, parsed.
struct Index {
    lang: Lang,
    files: Vec<Parsed>,
    /// What was left out; each makes the answer possibly incomplete.
    notes: BTreeSet<&'static str>,
}

/// The files to look at, or `None` for a call that was given up.
fn candidates(
    workspace: &Workspace,
    path: Option<&str>,
    cancel: &Cancel,
    notes: &mut BTreeSet<&'static str>,
) -> Result<Vec<(PathBuf, Lang, u64)>, String> {
    let bases: Vec<PathBuf> = match path {
        Some(path) => vec![workspace.resolve(path).map_err(|error| error.to_string())?],
        None => workspace
            .roots()
            .into_iter()
            .map(Path::to_path_buf)
            .collect(),
    };
    let started = Instant::now();
    let mut files = Vec::new();
    for base in bases {
        for entry in walker(&base, true).build() {
            cancel.check().map_err(|error| error.to_string())?;
            if files.len() >= MAX_FILES || started.elapsed() > TIME_LIMIT {
                notes.insert("stopped early: give a narrower path");
                return Ok(files);
            }
            let Ok(entry) = entry else { continue };
            if entry.file_type().is_some_and(|kind| kind.is_dir()) {
                continue;
            }
            let Some(lang) = Lang::of_path(entry.path()) else {
                continue;
            };
            // Resolving refuses a link or junction that leaves the working folders.
            let Ok(full) = workspace.resolve(&entry.path().to_string_lossy()) else {
                continue;
            };
            if withheld_by_rule(workspace, &READERS, &full) {
                notes.insert("files a permission rule covers were left out");
                continue;
            }
            let Ok(meta) = full.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            if meta.len() > MAX_FILE_BYTES {
                notes.insert("oversized files were skipped");
                continue;
            }
            files.push((full, lang, meta.len()));
        }
    }
    Ok(files)
}

/// The language to search: the one asked for, the path's, the project's, or the only one there.
fn language(
    workspace: &Workspace,
    args: &Args,
    files: &[(PathBuf, Lang, u64)],
) -> Result<Lang, String> {
    if let Some(lang) = args.lang.as_deref().and_then(Lang::from_name) {
        return Ok(lang);
    }
    if let Some(lang) = args
        .path
        .as_deref()
        .and_then(|p| Lang::of_path(Path::new(p)))
    {
        return Ok(lang);
    }
    let present: Vec<Lang> = [Lang::Rust, Lang::TypeScript, Lang::Python, Lang::Go]
        .into_iter()
        .filter(|lang| files.iter().any(|file| file.1 == *lang))
        .collect();
    let marked: Vec<Lang> = [
        ("Cargo.toml", Lang::Rust),
        ("tsconfig.json", Lang::TypeScript),
        ("package.json", Lang::TypeScript),
        ("pyproject.toml", Lang::Python),
        ("setup.py", Lang::Python),
        ("go.mod", Lang::Go),
    ]
    .into_iter()
    .filter(|(file, lang)| present.contains(lang) && workspace.root().join(file).is_file())
    .map(|(_, lang)| lang)
    .collect();
    let mut distinct = marked;
    distinct.dedup();
    match (distinct.as_slice(), present.as_slice()) {
        ([lang], _) | ([], [lang]) => Ok(*lang),
        ([], []) => Err("unsupported: no Rust, TypeScript, Python or Go files here".into()),
        _ => Err(format!(
            "ambiguous language: give lang as one of {}",
            present
                .iter()
                .map(|lang| lang.name())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

fn index(workspace: &Workspace, args: &Args, cancel: &Cancel) -> Result<Index, String> {
    let mut notes = BTreeSet::new();
    let found = candidates(workspace, args.path.as_deref(), cancel, &mut notes)?;
    let lang = language(workspace, args, &found)?;
    let started = Instant::now();
    let mut total = 0;
    let mut files = Vec::new();
    for (path, _, size) in found.into_iter().filter(|file| file.1 == lang) {
        cancel.check().map_err(|error| error.to_string())?;
        total += size;
        if total > MAX_TOTAL_BYTES || started.elapsed() > TIME_LIMIT {
            notes.insert("stopped early: give a narrower path");
            break;
        }
        // Text only: a file that is not UTF-8 is not source.
        let Ok(source) = std::fs::read_to_string(&path) else {
            continue;
        };
        match analyze(lang, &path, &source, &args.symbol) {
            Some(syntax) => files.push(Parsed {
                path,
                source,
                syntax,
            }),
            None => {
                notes.insert("a file took too long to parse and was skipped");
            }
        }
    }
    Ok(Index { lang, files, notes })
}

fn enclosing(file: &Parsed, within: Option<usize>) -> String {
    within
        .and_then(|def| file.syntax.defs.get(def))
        .map_or_else(
            || "at file level".to_owned(),
            |def| format!("in {}", def.name),
        )
}

impl Index {
    fn site(file: &Parsed, at: Point, label: String) -> Site {
        Site {
            path: file.path.clone(),
            at,
            label,
        }
    }

    fn definitions(&self, name: &str) -> Vec<Site> {
        self.files
            .iter()
            .flat_map(|file| {
                file.syntax
                    .defs
                    .iter()
                    .filter(move |def| def.name == name)
                    .map(move |def| Self::site(file, def.at, String::new()))
            })
            .collect()
    }

    /// The definitions that call `symbol`, directly or through up to `depth` levels.
    fn callers(&self, symbol: &str, depth: usize) -> Vec<(Site, bool)> {
        let mut names = BTreeSet::from([symbol.to_owned()]);
        let mut seen = BTreeSet::new();
        let mut found = Vec::new();
        for level in 1..=depth {
            let mut next = BTreeSet::new();
            for (number, file) in self.files.iter().enumerate() {
                for call in file.syntax.calls.iter().filter(|c| names.contains(&c.name)) {
                    // One entry per calling definition; file-level calls, one per line.
                    let key = (number, call.within, call.within.map_or(call.at.line, |_| 0));
                    if !seen.insert(key) {
                        continue;
                    }
                    let mut label = enclosing(file, call.within);
                    if depth > 1 {
                        let _ = write!(label, ", depth {level}");
                    }
                    let def = call.within.and_then(|def| file.syntax.defs.get(def));
                    let test = def.is_some_and(|def| def.is_test);
                    if let Some(def) = def {
                        next.insert(def.name.clone());
                    }
                    found.push((Self::site(file, call.at, label), test));
                }
            }
            names = next;
        }
        found
    }

    fn callees(&self, symbol: &str) -> Vec<Site> {
        let mut found = BTreeMap::new();
        for file in &self.files {
            for call in &file.syntax.calls {
                let def = call.within.and_then(|def| file.syntax.defs.get(def));
                if def.is_some_and(|def| def.name == symbol) {
                    found.entry(call.name.clone()).or_insert_with(|| {
                        Self::site(file, call.at, format!("calls {}", call.name))
                    });
                }
            }
        }
        found.into_values().collect()
    }

    /// The syntax answer, or why syntax cannot tell.
    fn answer(&self, query: Query, symbol: &str) -> Result<Vec<Site>, String> {
        Ok(match query {
            Query::Definition => self.definitions(symbol),
            Query::References => self
                .files
                .iter()
                .flat_map(|file| {
                    file.syntax.mentions.iter().map(move |at| {
                        let inside = file
                            .syntax
                            .defs
                            .iter()
                            .enumerate()
                            .filter(|(_, d)| d.at.line <= at.line && at.line <= d.end_line)
                            .max_by_key(|(_, d)| d.at)
                            .map(|(number, _)| number);
                        Self::site(file, *at, enclosing(file, inside))
                    })
                })
                .collect(),
            Query::Implementations => {
                let found: Vec<Site> = self
                    .files
                    .iter()
                    .flat_map(|file| {
                        file.syntax.implementers.iter().map(move |(name, at)| {
                            Self::site(file, *at, format!("implemented by {name}"))
                        })
                    })
                    .collect();
                if self.lang == Lang::Go || found.is_empty() {
                    return Err("unresolved: syntax alone cannot tell what implements this \
                        (implicit, generated or structural implementations)"
                        .into());
                }
                found
            }
            Query::Callers => self.callers(symbol, 1).into_iter().map(|c| c.0).collect(),
            Query::Impact => self
                .callers(symbol, IMPACT_DEPTH)
                .into_iter()
                .map(|c| c.0)
                .collect(),
            Query::Tests => self
                .callers(symbol, IMPACT_DEPTH)
                .into_iter()
                .filter(|c| c.1)
                .map(|c| c.0)
                .collect(),
            Query::Callees => self.callees(symbol),
        })
    }
}

/// The source line of a site, `None` where its text must not be shown: outside the working
/// folders, under a permission rule, or too large to read.
fn line_of(workspace: &Workspace, index: &Index, site: &Site) -> Option<String> {
    if let Some(file) = index.files.iter().find(|file| file.path == site.path) {
        return file.source.lines().nth(site.at.line).map(str::to_owned);
    }
    let full = workspace.resolve(&site.path.to_string_lossy()).ok()?;
    if withheld_by_rule(workspace, &READERS, &full) || full.metadata().ok()?.len() > MAX_FILE_BYTES
    {
        return None;
    }
    let source = std::fs::read_to_string(full).ok()?;
    source.lines().nth(site.at.line).map(str::to_owned)
}

fn render(
    workspace: &Workspace,
    index: &Index,
    args: &Args,
    answer: Result<Vec<Site>, String>,
    proven: bool,
    server: Option<&str>,
) -> String {
    let label = if proven {
        "proven: language server"
    } else {
        "heuristic: tree-sitter syntax matched by name; may miss or include unrelated symbols"
    };
    let mut out = format!(
        "codeq {} {} ({}) [{label}]",
        args.query.name(),
        args.symbol,
        index.lang.name()
    );
    if let Some(why) = server {
        let _ = write!(out, "\n[language server not used: {why}]");
    }
    match answer {
        Err(why) => {
            let _ = write!(out, "\n{why}");
        }
        Ok(sites) if sites.is_empty() => out.push_str("\nnone found"),
        Ok(sites) => {
            for site in sites.iter().take(MAX_RESULTS) {
                let _ = write!(out, "\n{}", workspace.display(&site.path));
                // Outside the working folders: the path only.
                if let Some(line) = line_of(workspace, index, site) {
                    let _ = write!(
                        out,
                        ":{}  {}  | {}",
                        site.at.line + 1,
                        site.label,
                        truncate_chars(line.trim(), LINE_CHARS)
                    );
                }
            }
            if sites.len() > MAX_RESULTS {
                let _ = write!(
                    out,
                    "\n[{} of {} shown: give a narrower path]",
                    MAX_RESULTS,
                    sites.len()
                );
            }
        }
    }
    for note in &index.notes {
        let _ = write!(out, "\n[{note}]");
    }
    out
}

/// The `codeq` tool of one session on this machine.
#[derive(Debug)]
pub struct CodeqTool {
    workspace: Workspace,
    backend: Option<Arc<dyn CodeBackend>>,
}

impl CodeqTool {
    #[must_use]
    pub fn new(workspace: Workspace, backend: Option<Arc<dyn CodeBackend>>) -> Self {
        CodeqTool { workspace, backend }
    }

    async fn run(&self, arguments: &str) -> Result<ToolOutput, String> {
        let args = arguments_of(arguments)?;
        let cancel = Cancel::default();
        let _give_up = cancel.on_drop();
        let (workspace, wanted) = (self.workspace.clone(), args.clone());
        let index = tokio::task::spawn_blocking(move || index(&workspace, &wanted, &cancel))
            .await
            .map_err(|error| error.to_string())??;
        let definitions = index.definitions(&args.symbol);
        let mut server = None;
        if let Some(backend) = &self.backend {
            let answer = backend
                .answer(CodeRequest {
                    query: args.query,
                    lang: index.lang,
                    symbol: &args.symbol,
                    definitions: &definitions,
                })
                .await;
            match answer {
                // A walk that left files out cannot have found every definition to ask about.
                ServerAnswer::Proven(mut sites) if index.notes.is_empty() => {
                    // One spelling of each path, so scope and syntax lookups compare.
                    for site in &mut sites {
                        if let Ok(full) = self.workspace.resolve(&site.path.to_string_lossy()) {
                            site.path = full;
                        }
                    }
                    if let Some(path) = &args.path {
                        let scope = self.workspace.resolve(path).map_err(|e| e.to_string())?;
                        sites.retain(|site| site.path.starts_with(&scope));
                    }
                    let mut proven = true;
                    if args.query == Query::Tests {
                        // Which of the server's callers are tests is read from syntax.
                        sites.retain(|site| {
                            index
                                .files
                                .iter()
                                .find(|file| file.path == site.path)
                                .is_some_and(|file| file.syntax.test_at(site.at.line))
                        });
                        proven = false;
                    }
                    let text = render(
                        &self.workspace,
                        &index,
                        &args,
                        Ok(sites),
                        proven,
                        (!proven).then_some("tests are told apart by syntax"),
                    );
                    return Ok(if proven {
                        ToolOutput::authoritative(text)
                    } else {
                        ToolOutput::unmarked(text)
                    });
                }
                ServerAnswer::Proven(_) => server = Some("files were left out".to_owned()),
                ServerAnswer::Unavailable(why) => server = Some(why),
            }
        }
        let answer = index.answer(args.query, &args.symbol);
        Ok(ToolOutput::unmarked(render(
            &self.workspace,
            &index,
            &args,
            answer,
            false,
            server.as_deref(),
        )))
    }
}

impl ToolProvider for CodeqTool {
    fn registered_builtin(&self) -> bool {
        true
    }

    fn read_only(&self, name: &str) -> bool {
        name == NAME
    }

    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: NAME.into(),
            description: DESCRIPTION.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "enum": ["definition", "references",
                        "implementations", "callers", "callees", "impact", "tests"]},
                    "symbol": {"type": "string", "description": "The bare name, without its module or class."},
                    "lang": {"type": "string", "enum": ["rust", "typescript", "python", "go"]},
                    "path": {"type": "string", "description": "A file or folder to limit the search to."}
                },
                "required": ["query", "symbol"],
                "additionalProperties": false
            }),
        }]
    }

    fn handles(&self, name: &str) -> bool {
        name == NAME
    }

    fn check(&self, _name: &str, arguments: &str) -> Result<ToolCheck, String> {
        let args = arguments_of(arguments)?;
        Ok(ToolCheck {
            summary: format!("code {} of {}", args.query.name(), args.symbol),
            // Reads only inside the working folders, like a search.
            ask: false,
            needs_context: false,
            command: None,
        })
    }

    fn call<'a>(
        &'a self,
        _context: &'a ToolContext<'a>,
        _name: &'a str,
        arguments: &'a str,
    ) -> ToolFuture<'a> {
        Box::pin(async move { self.run(arguments).await.map(|output| output.text) })
    }

    fn call_marked<'a>(
        &'a self,
        _context: &'a ToolContext<'a>,
        _name: &'a str,
        arguments: &'a str,
    ) -> ToolFuture<'a, ToolOutput> {
        Box::pin(self.run(arguments))
    }
}
