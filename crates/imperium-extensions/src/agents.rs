//! Named subagents: Markdown files with YAML front matter, in the Claude Code format, that a
//! plugin, the user or a project ships. The root agent delegates to one by name
//! (`spawn_agent`'s `agent` argument); the file's body is the subagent's instructions.
//!
//! ```text
//! ---
//! name: code-reviewer
//! description: Reviews a diff for bugs. Use after a change is written.
//! tools: read_file, grep        # or a YAML list; left out: the parent's tools
//! model: inherit                # or a model id or spec; left out: normal routing
//! tier: economy                 # or specialist, frontier; wins over model for routing
//! ---
//! You review code. ...
//! ```
//!
//! Only each agent's name and description go in the root's prompt; the file's body is read into
//! the subagent when it starts. Sources, lowest precedence first, by name: plugins' `agents/`,
//! the user's `<config>/agents/`, the project's `.claude/agents/`, the project's
//! `.imperium/agents/`. A project's files are repository content, so they are read only for a
//! trusted project (the caller decides). A file can narrow what its agent may use and choose its
//! model; it never grants a permission: that is decided where tools run, not here.

mod yaml;

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use yaml::{Value, front_matter};

pub(crate) use yaml::text_front_matter;

/// Longest agent file read; a bigger one is repository noise, not instructions.
const MAX_FILE_BYTES: u64 = 64 * 1024;
/// Longest description kept.
const DESCRIPTION_CHARS: usize = 1_000;
/// Longest description line in the root's index.
const INDEX_CHARS: usize = 200;
/// Most agents listed in the root's index.
const INDEX_LIMIT: usize = 40;
/// How deep below an `agents/` folder files are looked for.
const MAX_DEPTH: usize = 3;
/// Longest `harness_settings` value: what `meta.setting` answers at most (RatioHost D8).
pub const MAX_HARNESS_SETTING_BYTES: usize = 4096;
/// Where the built-in profiles come from ([`builtin_profiles`]).
pub const BUILTIN_ORIGIN: &str = "builtin";

/// One named subagent, as its file defines it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDef {
    /// `machine`: the paired computer whose model runs it, or `here`.
    pub machine: Option<String>,
    /// Kebab-case; what `spawn_agent`'s `agent` argument names.
    pub name: String,
    /// What the agent is for and when to use it.
    pub description: String,
    /// The tools the file lists, as written (Claude Code's names are mapped by [`resolve_tool`]);
    /// `None`: not narrowed, so the parent's tools.
    pub tools: Option<Vec<String>>,
    /// The file lists `tools` with nothing in the list. A subagent treats that as not narrowed
    /// (`tools` is then `None`); an agent run as the root of an evaluation has no tools.
    pub no_tools: bool,
    /// A model id or spec, or `inherit` (the delegating agent's model); `None`: the delegation's
    /// ordinary routing.
    pub model: Option<String>,
    /// `tier`: the capability tier the agent wants (`economy`, `specialist` or `frontier`), as
    /// written. It wins over `model` for routing; the engine reads it, and a value it does not
    /// know is a notice, not an error. `None`: the file names no tier.
    pub tier: Option<String>,
    /// Skills the agent starts with, as the file lists them under `skills` (a full name such as
    /// `doctrine:coding`, or a bare one). The engine loads each through the skill loader when
    /// the agent starts, so its text is in the agent's first request.
    pub skills: Vec<String>,
    /// The namespace of a pack's agents (the pack's `skills_prefix`): the agent is
    /// `<namespace>:<name>`. `None` for every other source, whose agents are bare.
    pub namespace: Option<String>,
    /// The agent's instructions: the file's body.
    pub prompt: String,
    /// `harness`: the loop the agent runs, `native` or `ratio:<package>` (a harness profile,
    /// RatioHost D8); `None`: native.
    pub harness: Option<String>,
    /// `harness_settings`: short text values merged into `[harness.settings."<package>"]` for
    /// this agent, and only when the profile is the user's own or built in.
    pub harness_settings: BTreeMap<String, String>,
    /// Where it came from: `plugin:<name>`, `user`, `project` or `builtin`.
    pub origin: String,
    /// The file.
    pub path: PathBuf,
}

impl AgentDef {
    /// `<namespace>:<name>` for a pack's agent, else the bare name.
    pub fn full_name(&self) -> String {
        match &self.namespace {
            Some(namespace) => format!("{namespace}:{}", self.name),
            None => self.name.clone(),
        }
    }
}

impl AgentDef {
    /// Appends the text of each skill the file lists to the agent's instructions, loaded with
    /// `load` (the skill loader: a skill's name to its text), so the agent starts with them. A
    /// skill that cannot be loaded is left out and reported in the returned notes.
    pub fn preload_skills(&mut self, load: &dyn Fn(&str) -> Result<String, String>) -> Vec<String> {
        let mut notes = Vec::new();
        for skill in self.skills.clone() {
            match load(&skill) {
                Ok(text) => self
                    .prompt
                    .push_str(&format!("

## Preloaded skill: {skill}

{text}")),
                Err(error) => notes.push(format!(
                    "the agent {}: the skill {skill} could not be preloaded ({error}), so it was                      left out",
                    self.full_name()
                )),
            }
        }
        notes
    }
}

/// The agent `name` names among `agents`: the full name first (so a user's `critic` and a
/// pack's `doctrine:critic` are each reached by their own), then a bare name that exactly one
/// agent has. A bare name several namespaced agents share finds none: use a full name.
pub fn find<'a>(agents: &'a [AgentDef], name: &str) -> Option<&'a AgentDef> {
    if let Some(agent) = agents.iter().find(|agent| agent.full_name() == name) {
        return Some(agent);
    }
    let mut bare = agents.iter().filter(|agent| agent.name == name);
    match (bare.next(), bare.next()) {
        (Some(only), None) => Some(only),
        _ => None,
    }
}

/// An `agents/` folder to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentFolder {
    /// The folder to read.
    pub dir: PathBuf,
    /// Where the folder came from, such as `user`, `project` or `plugin:<name>`.
    pub origin: String,
    /// The namespace of its agents (a pack's `skills_prefix`).
    pub namespace: Option<String>,
}

impl AgentFolder {
    /// A folder with no namespace.
    pub fn new(dir: PathBuf, origin: impl Into<String>) -> Self {
        AgentFolder {
            dir,
            origin: origin.into(),
            namespace: None,
        }
    }

    /// A pack's `agents/` folder (origin `pack:<name>`): its agents are `<prefix>:<name>` when
    /// the pack has a prefix, as its skills are.
    pub fn pack(dir: PathBuf, pack_name: &str, prefix: Option<&str>) -> Self {
        AgentFolder {
            dir,
            origin: format!("pack:{pack_name}"),
            namespace: prefix
                .map(str::trim)
                .filter(|prefix| !prefix.is_empty())
                .map(str::to_string),
        }
    }
}

/// Reads agent files from `folders`, lowest precedence first: an agent of the same full name in
/// a later folder replaces an earlier one. Returns the agents by name, and what to tell the user
/// (a file that could not be used, and the keys it has that are ignored).
pub fn discover(folders: &[AgentFolder]) -> (Vec<AgentDef>, Vec<String>) {
    discover_with(folders, &|_, text| Ok(text.to_string()))
}

/// Filters an agent definition before parsing it.
pub type AgentFilter<'a> = dyn Fn(&Path, &str) -> Result<String, String> + 'a;

pub(crate) fn discover_with(
    folders: &[AgentFolder],
    filter: &AgentFilter<'_>,
) -> (Vec<AgentDef>, Vec<String>) {
    let mut agents: BTreeMap<String, AgentDef> = BTreeMap::new();
    let mut notices = Vec::new();
    for folder in folders {
        let mut files = collect_files(&folder.dir, 0);
        files.sort();
        // Names seen in this folder, so two files of one source do not silently shadow.
        let mut here: BTreeMap<String, PathBuf> = BTreeMap::new();
        for file in files {
            let (agent, mut found) = read_file(&file, &folder.origin, filter);
            notices.append(&mut found);
            let Some(mut agent) = agent else {
                continue;
            };
            agent.namespace = folder.namespace.clone();
            let full = agent.full_name();
            if let Some(first) = here.get(&full) {
                notices.push(format!(
                    "{}: the agent {} is already defined by {}, so this file was ignored",
                    file.display(),
                    full,
                    first.display()
                ));
                continue;
            }
            here.insert(full.clone(), file);
            agents.insert(full, agent);
        }
    }
    (agents.into_values().collect(), notices)
}

/// How many Markdown files a folder holds (what an untrusted project would have offered).
pub fn count_files(dir: &Path) -> usize {
    collect_files(dir, 0).len()
}

/// The Markdown files in `dir` and in its sub-folders down to [`MAX_DEPTH`], in directory order.
fn collect_files(dir: &Path, depth: usize) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let kind = entry.file_type().ok()?;
            Some(if kind.is_dir() {
                if depth < MAX_DEPTH {
                    collect_files(&path, depth + 1)
                } else {
                    Vec::new()
                }
            } else if path.extension().is_some_and(|extension| extension == "md") {
                vec![path]
            } else {
                Vec::new()
            })
        })
        .flatten()
        .collect()
}

fn read_file(
    path: &Path,
    origin: &str,
    filter: &AgentFilter<'_>,
) -> (Option<AgentDef>, Vec<String>) {
    let shown = path.display();
    // A symlink in a repository can point anywhere on the machine; its target is not
    // instructions someone chose to ship.
    if origin == "project"
        && std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
    {
        return (
            None,
            vec![format!("{shown}: a symbolic link, so it was skipped")],
        );
    }
    // Regular files only (opening a FIFO would wait for a writer), and never more than the
    // limit is read, whatever the file grows to.
    match std::fs::metadata(path) {
        Ok(meta) if !meta.is_file() => {
            return (
                None,
                vec![format!("{shown}: not a regular file, so it was skipped")],
            );
        }
        Ok(meta) if meta.len() > MAX_FILE_BYTES => return (None, too_big(path)),
        Err(error) => return (None, vec![format!("{shown}: {error}")]),
        Ok(_) => {}
    }
    let mut text = String::new();
    let read = std::fs::File::open(path)
        .and_then(|file| file.take(MAX_FILE_BYTES + 1).read_to_string(&mut text));
    if let Err(error) = read {
        return (None, vec![format!("{shown}: {error}")]);
    }
    if text.len() as u64 > MAX_FILE_BYTES {
        return (None, too_big(path));
    }
    let text = match filter(path, &text) {
        Ok(text) => text,
        Err(why) => return (None, vec![format!("{shown}: {why}")]),
    };
    match parse(&text, origin, path) {
        Ok((agent, ignored)) => {
            let notices = (!ignored.is_empty())
                .then(|| {
                    format!(
                        "{shown}: ignored the unsupported front matter key(s) {}",
                        ignored.join(", ")
                    )
                })
                .into_iter()
                .collect();
            (Some(agent), notices)
        }
        Err(error) => (None, vec![format!("{shown}: {error}, so it was skipped")]),
    }
}

fn too_big(path: &Path) -> Vec<String> {
    vec![format!(
        "{}: over {} KiB, so it was skipped",
        path.display(),
        MAX_FILE_BYTES / 1024
    )]
}

/// Whether `dir`, or a folder between it and `project`, is a symbolic link: a repository can
/// point such a folder anywhere on the machine.
pub fn is_linked_below(dir: &Path, project: &Path) -> bool {
    dir.ancestors()
        .take_while(|folder| *folder != project)
        .any(|folder| {
            std::fs::symlink_metadata(folder).is_ok_and(|meta| meta.file_type().is_symlink())
        })
}

/// Parses one agent file. Returns the agent and the front matter keys that were ignored.
pub fn parse(text: &str, origin: &str, path: &Path) -> Result<(AgentDef, Vec<String>), String> {
    let (fields, body) = front_matter(text)?;
    let mut ignored = Vec::new();
    let mut name = None;
    let mut description = None;
    let mut tools = None;
    let mut model = None;
    let mut tier = None;
    let mut skills = Vec::new();
    let mut harness = None;
    let mut harness_settings = BTreeMap::new();
    let mut machine = None;
    for (key, value) in fields {
        match key.as_str() {
            "name" => name = Some(scalar(&key, value)?),
            "description" => description = Some(scalar(&key, value)?),
            "model" => model = Some(scalar(&key, value)?),
            "tier" => tier = Some(scalar(&key, value)?),
            "machine" => machine = Some(scalar(&key, value)?.trim().to_string()),
            // A repeated `skills` key adds to the earlier items (the YAML reader already folds
            // repeats, so this holds one value).
            "skills" => {
                let listed = list_field("skills", value)?;
                // Fold so duplicates within `listed` are dropped too, as the old loop did.
                skills = listed.into_iter().fold(skills, |mut acc, item| {
                    if !acc.contains(&item) {
                        acc.push(item);
                    }
                    acc
                });
            }
            "harness" => harness = Some(harness_field(scalar(&key, value)?)?),
            "harness_settings" => harness_settings = settings_field(value)?,
            "tools" => tools = Some(list_field("tools", value)?),
            _ => ignored.push(key.clone()),
        }
    }
    let name = name
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .ok_or("the front matter has no name")?;
    if !is_kebab_case(&name) {
        return Err(format!(
            "the name {name:?} is not kebab-case (lowercase letters, digits and single hyphens)"
        ));
    }
    let description = description
        .map(|description| description.trim().to_string())
        .filter(|description| !description.is_empty())
        .ok_or("the front matter has no description")?;
    let prompt = body.trim().to_string();
    if prompt.is_empty() {
        return Err("it has no instructions (nothing after the front matter)".into());
    }
    let model = model
        .map(|model| model.trim().to_string())
        .filter(|model| !model.is_empty());
    let tier = tier
        .map(|tier| tier.trim().to_string())
        .filter(|tier| !tier.is_empty());
    let agent = AgentDef {
        name,
        description: description.chars().take(DESCRIPTION_CHARS).collect(),
        // An empty list says nothing: the same as leaving `tools` out.
        no_tools: tools.as_ref().is_some_and(Vec::is_empty),
        tools: tools.filter(|tools| !tools.is_empty()),
        model,
        tier,
        skills,
        namespace: None,
        prompt,
        harness,
        harness_settings,
        machine: machine.filter(|name: &String| !name.is_empty()),
        origin: origin.to_string(),
        path: path.to_path_buf(),
    };
    Ok((agent, ignored))
}

/// The items of a `skills` or `tools` value (comma-separated text or a list): trimmed, without
/// blanks, each kept once in first-seen order.
fn list_field(key: &str, value: Value) -> Result<Vec<String>, String> {
    let items: Vec<String> = match value {
        Value::Text(text) => text.split(',').map(str::to_string).collect(),
        Value::List(items) => items,
        Value::Map(_) => return Err(format!("{key} must be text or a list")),
    };
    Ok(items
        .into_iter()
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .fold(Vec::new(), |mut listed, item| {
            if !listed.contains(&item) {
                listed.push(item);
            }
            listed
        }))
}

fn scalar(key: &str, value: Value) -> Result<String, String> {
    match value {
        Value::Text(text) => Ok(text),
        Value::List(_) => Err(format!("{key} must be text, not a list")),
        Value::Map(_) => Err(format!("{key} must be text, not a table")),
    }
}

/// `harness`: `native`, or `ratio:` and a package name (qualified or bare) or the absolute path
/// of a `.ratio` file. The package is resolved when the agent runs, never here.
fn harness_field(text: String) -> Result<String, String> {
    let text = text.trim();
    if text == "native" {
        return Ok(text.to_owned());
    }
    match text.strip_prefix("ratio:") {
        Some(package) if !package.trim().is_empty() => Ok(format!("ratio:{}", package.trim())),
        _ => Err(format!(
            "harness {text:?} is neither `native` nor `ratio:<package>`"
        )),
    }
}

/// `harness_settings`: a table of short text values, each key an identifier (ASCII letters,
/// digits and `_`, 1 to 64 characters) and each value at most
/// [`MAX_HARNESS_SETTING_BYTES`]. A file breaking either is refused when it loads.
fn settings_field(value: Value) -> Result<BTreeMap<String, String>, String> {
    let Value::Map(entries) = value else {
        return Err("harness_settings must be a table of `key: value` lines".into());
    };
    let mut out = BTreeMap::new();
    for (key, text) in entries {
        if key.is_empty()
            || key.len() > 64
            || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(format!("harness_settings key {key:?} is not an identifier"));
        }
        if text.len() > MAX_HARNESS_SETTING_BYTES {
            return Err(format!(
                "harness_settings.{key} is over {} KiB",
                MAX_HARNESS_SETTING_BYTES / 1024
            ));
        }
        out.insert(key, text);
    }
    Ok(out)
}

/// The built-in harness profiles: one per package Imperium ships (`emperor`, `consul`, ...),
/// named after it, whose `harness` is `ratio:user:<name>`. Their bodies are empty: a Ratio entry
/// reads the engine's own instructions through `context.system_default`.
pub fn builtin_profiles(packages: &[&str]) -> Vec<AgentDef> {
    packages
        .iter()
        .filter(|name| is_kebab_case(name))
        .map(|name| AgentDef {
            name: (*name).to_owned(),
            description: format!("Runs the {name} Ratio harness that Imperium ships."),
            tools: None,
            no_tools: false,
            model: None,
            tier: None,
            skills: Vec::new(),
            namespace: None,
            prompt: String::new(),
            harness: Some(format!("ratio:user:{name}")),
            harness_settings: BTreeMap::new(),
            machine: None,
            origin: BUILTIN_ORIGIN.to_owned(),
            path: PathBuf::new(),
        })
        .collect()
}

fn is_kebab_case(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// The names of Imperium's tools that stand for one of Claude Code's tool names, so a file
/// written for Claude Code keeps working. Empty for any other name.
pub fn claude_tool_names(name: &str) -> &'static [&'static str] {
    match name {
        "Bash" => &["run_command", "command_output", "command_stop"],
        "Read" => &["read_file"],
        "Write" => &["write_file"],
        "Edit" | "MultiEdit" => &["edit_file"],
        "LS" => &["list_dir"],
        "Glob" => &["glob", "list_dir"],
        "Grep" => &["grep"],
        "WebFetch" => &["web_fetch"],
        "WebSearch" => &["web_search"],
        "Task" | "Agent" => &["spawn_agent"],
        _ => &[],
    }
}

/// What a tool name in an agent file stands for among `offered` (the tools the parent has):
/// the same name, or what Claude Code's name of that tool maps to. Empty when none of them is
/// offered.
pub fn resolve_tool<'a>(name: &str, offered: &'a [String]) -> Vec<&'a str> {
    if let Some(exact) = offered.iter().find(|offered| offered.as_str() == name) {
        return vec![exact.as_str()];
    }
    claude_tool_names(name)
        .iter()
        .filter_map(|mapped| {
            offered
                .iter()
                .find(|offered| offered.as_str() == *mapped)
                .map(String::as_str)
        })
        .collect()
}

/// The lines of the root's index: name, description (the first line, shortened) and source.
pub(crate) fn index_lines(agents: &[AgentDef]) -> String {
    let listed = agents.iter().take(INDEX_LIMIT).map(|agent| {
        let first = agent
            .description
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default();
        let shown: String = first.chars().take(INDEX_CHARS).collect();
        let dots = if first.chars().count() > INDEX_CHARS {
            "..."
        } else {
            ""
        };
        format!("- {}: {shown}{dots}\n", agent.full_name())
    });
    let more = (agents.len() > INDEX_LIMIT)
        .then(|| format!("- ... and {} more\n", agents.len() - INDEX_LIMIT));
    listed.chain(more).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A harness profile: `harness` names a Ratio package, and `harness_settings` is a table of
    /// short text values; a value over 4 KiB or a key that is not an identifier refuses the file.
    #[test]
    fn a_profile_names_its_harness_and_settings() {
        let text = [
            "---",
            "name: careful",
            "description: d",
            "harness: ratio:user:consul",
            "harness_settings:",
            "  methods: \"warrant,defeater\"",
            "  depth: 2",
            "---",
            "Body",
        ]
        .join("\n");
        let agent = parse_ok(&text);
        assert_eq!(agent.harness.as_deref(), Some("ratio:user:consul"));
        assert_eq!(
            agent.harness_settings.get("methods").map(String::as_str),
            Some("warrant,defeater")
        );
        assert_eq!(
            agent.harness_settings.get("depth").map(String::as_str),
            Some("2")
        );
        let file = |front: &str| format!("---\nname: a\ndescription: d\n{front}\n---\nB");
        let native = parse_ok(&file("harness: native"));
        assert_eq!(native.harness.as_deref(), Some("native"));
        let big = "x".repeat(MAX_HARNESS_SETTING_BYTES + 1);
        let error = parse_err(&file(&format!(
            "harness: ratio:consul\nharness_settings:\n  methods: {big}"
        )));
        assert!(error.contains("over 4 KiB"), "{error}");
        let error = parse_err(&file("harness: consul"));
        assert!(error.contains("ratio:<package>"), "{error}");
        let error = parse_err(&file("harness_settings:\n  bad-key: x"));
        assert!(error.contains("not an identifier"), "{error}");
    }

    #[test]
    fn the_builtin_profiles_name_the_shipped_packages() {
        let profiles = builtin_profiles(&["emperor", "consul"]);
        assert_eq!(profiles.len(), 2);
        assert_eq!(profiles[1].name, "consul");
        assert_eq!(profiles[1].harness.as_deref(), Some("ratio:user:consul"));
        assert_eq!(profiles[1].origin, BUILTIN_ORIGIN);
    }

    fn parse_ok(text: &str) -> AgentDef {
        parse(text, "user", Path::new("a.md")).unwrap().0
    }

    fn list(items: &[&str]) -> Option<Vec<String>> {
        Some(items.iter().map(|item| item.to_string()).collect())
    }

    fn parse_err(text: &str) -> String {
        parse(text, "user", Path::new("a.md")).unwrap_err()
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn file(name: &str, description: &str, body: &str) -> String {
        format!("---\nname: {name}\ndescription: {description}\n---\n{body}\n")
    }

    #[test]
    fn a_minimal_file_is_an_agent_that_inherits_everything() {
        let agent = parse_ok("---\nname: reviewer\ndescription: Reviews diffs\n---\nBe strict.\n");
        assert_eq!(agent.name, "reviewer");
        assert_eq!(agent.description, "Reviews diffs");
        assert_eq!(agent.prompt, "Be strict.");
        assert_eq!(agent.tools, None);
        assert_eq!(agent.model, None);
        assert_eq!(agent.origin, "user");
    }

    #[test]
    fn a_tier_is_read_beside_the_model() {
        let agent = parse_ok("---\nname: a\ndescription: d\ntier: economy\nmodel: haiku\n---\nx");
        assert_eq!(agent.tier.as_deref(), Some("economy"));
        assert_eq!(agent.model.as_deref(), Some("haiku"));
    }

    #[test]
    fn an_empty_tier_is_no_tier() {
        let blank = parse_ok("---\nname: a\ndescription: d\ntier:\n---\nx");
        assert_eq!(blank.tier, None);
        let quoted = parse_ok("---\nname: a\ndescription: d\ntier: \"  \"\n---\nx");
        assert_eq!(quoted.tier, None);
    }

    #[test]
    fn tools_are_a_comma_list_a_block_list_or_an_inline_list() {
        let comma = parse_ok("---\nname: a\ndescription: d\ntools: Read, Grep ,Bash\n---\nx");
        assert_eq!(comma.tools, list(&["Read", "Grep", "Bash"]));
        let block =
            parse_ok("---\nname: a\ndescription: d\ntools:\n  - Read\n  - \"Grep\"\n---\nx");
        assert_eq!(block.tools, list(&["Read", "Grep"]));
        let flush =
            parse_ok("---\nname: a\ndescription: d\ntools:\n- Read\n- grep\nmodel: m\n---\nx");
        assert_eq!(flush.tools, list(&["Read", "grep"]));
        assert_eq!(flush.model.as_deref(), Some("m"));
        let inline = parse_ok("---\nname: a\ndescription: d\ntools: [Read, 'Grep']\n---\nx");
        assert_eq!(inline.tools, list(&["Read", "Grep"]));
        // Nothing listed says nothing.
        for empty in ["tools:", "tools: ", "tools: []", "tools: \" \""] {
            let agent = parse_ok(&format!("---\nname: a\ndescription: d\n{empty}\n---\nx"));
            assert_eq!(agent.tools, None, "{empty}");
        }
    }

    #[test]
    fn descriptions_may_be_quoted_folded_or_blocks() {
        let quoted = parse_ok(
            "---\nname: a\ndescription: \"Use it when: x.\\n\\n<example>hi \\\"there\\\"</example>\"\n---\nx",
        );
        assert_eq!(
            quoted.description,
            "Use it when: x.\n\n<example>hi \"there\"</example>"
        );
        let single = parse_ok("---\nname: a\ndescription: 'it''s fine'\n---\nx");
        assert_eq!(single.description, "it's fine");
        let folded = parse_ok("---\nname: a\ndescription: >\n  one\n  two\n\n  three\n---\nx");
        assert_eq!(folded.description, "one two\nthree");
        let literal = parse_ok("---\nname: a\ndescription: |\n  one\n  two\n---\nx");
        assert_eq!(literal.description, "one\ntwo");
        let continued = parse_ok("---\nname: a\ndescription: starts here\n  and goes on\n---\nx");
        assert_eq!(continued.description, "starts here and goes on");
        let multi = parse_ok("---\nname: a\ndescription: \"first\n  second\"\n---\nx");
        assert_eq!(multi.description, "first second");
    }

    #[test]
    fn crlf_files_and_a_byte_order_mark_are_read() {
        let agent = parse_ok(
            "\u{feff}---\r\nname: a\r\ndescription: d\r\nmodel: inherit\r\n---\r\nBody\r\n",
        );
        assert_eq!(agent.name, "a");
        assert_eq!(agent.model.as_deref(), Some("inherit"));
        assert_eq!(agent.prompt, "Body");
    }

    #[test]
    fn unknown_keys_are_ignored_and_reported() {
        let (agent, ignored) = parse(
            "---\nname: a\ndescription: d\ncolor: blue\nhooks:\n  - x\nskills:\n  - x\n---\nBody",
            "user",
            Path::new("a.md"),
        )
        .unwrap();
        assert_eq!(agent.name, "a");
        // `skills` is honoured (preloaded at start), so it is not among the ignored keys.
        assert_eq!(ignored, vec!["color".to_string(), "hooks".to_string()]);
        assert_eq!(agent.skills, ["x"]);
    }

    #[test]
    fn a_file_that_cannot_be_an_agent_says_why() {
        assert!(parse_err("no front matter at all").contains("no front matter"));
        assert!(parse_err("---\nname: a\ndescription: d\nBody").contains("not closed"));
        assert!(parse_err("---\ndescription: d\n---\nBody").contains("no name"));
        assert!(parse_err("---\nname: a\n---\nBody").contains("no description"));
        assert!(parse_err("---\nname: a\ndescription: \"\"\n---\nBody").contains("no description"));
        assert!(
            parse_err("---\nname: Not Kebab\ndescription: d\n---\nBody").contains("kebab-case")
        );
        assert!(parse_err("---\nname: a--b\ndescription: d\n---\nBody").contains("kebab-case"));
        assert!(parse_err("---\nname: a\ndescription: d\n---\n\n  \n").contains("no instructions"));
        // Bad YAML: an unterminated quote, an unclosed list, a line that is not a key, stray
        // indentation, text after a closing quote, a list where text belongs.
        assert!(parse_err("---\nname: a\ndescription: \"open\n---\nBody").contains("never closed"));
        assert!(
            parse_err("---\nname: a\ndescription: d\ntools: [Read\n---\nBody")
                .contains("not closed")
        );
        assert!(
            parse_err("---\nname: a\ndescription: d\njust some words\n---\nBody")
                .contains("line 3")
        );
        assert!(parse_err("---\n  name: a\ndescription: d\n---\nBody").contains("indentation"));
        assert!(
            parse_err("---\nname: a\ndescription: \"x\" y\n---\nBody")
                .contains("after the closing")
        );
        assert!(parse_err("---\nname: a\ndescription:\n  - x\n---\nBody").contains("not a list"));
    }

    #[test]
    fn claude_code_tool_names_map_to_imperiums() {
        let offered: Vec<String> = ["read_file", "grep", "run_command", "web_fetch"]
            .iter()
            .map(|name| name.to_string())
            .collect();
        assert_eq!(resolve_tool("Read", &offered), vec!["read_file"]);
        assert_eq!(resolve_tool("grep", &offered), vec!["grep"]);
        assert_eq!(resolve_tool("Bash", &offered), vec!["run_command"]);
        assert_eq!(resolve_tool("WebFetch", &offered), vec!["web_fetch"]);
        // Not offered, or not a tool at all.
        assert!(resolve_tool("Write", &offered).is_empty());
        assert!(resolve_tool("telepathy", &offered).is_empty());
    }

    #[test]
    fn a_later_source_replaces_an_earlier_one_by_name() {
        let root = tempfile::tempdir().unwrap();
        let plugin = root.path().join("plugin");
        let user = root.path().join("user");
        let claude = root.path().join("proj/.claude/agents");
        let imperium = root.path().join("proj/.imperium/agents");
        write(
            &plugin.join("a.md"),
            &file("shared", "from plugin", "plugin body"),
        );
        write(
            &plugin.join("only-plugin.md"),
            &file("only-plugin", "p", "b"),
        );
        write(
            &user.join("a.md"),
            &file("shared", "from user", "user body"),
        );
        write(
            &claude.join("a.md"),
            &file("shared", "from .claude", "claude body"),
        );
        write(
            &claude.join("b.md"),
            &file("both", "from .claude", "claude body"),
        );
        write(
            &imperium.join("b.md"),
            &file("both", "from .imperium", "imperium body"),
        );
        let (agents, notices) = discover(&[
            AgentFolder::new(plugin, "plugin:p"),
            AgentFolder::new(user, "user"),
            AgentFolder::new(claude, "project"),
            AgentFolder::new(imperium, "project"),
        ]);
        assert!(notices.is_empty(), "{notices:?}");
        let by_name = |name: &str| agents.iter().find(|agent| agent.name == name).unwrap();
        assert_eq!(by_name("shared").description, "from .claude");
        assert_eq!(by_name("shared").origin, "project");
        assert_eq!(by_name("both").description, "from .imperium");
        assert_eq!(by_name("only-plugin").origin, "plugin:p");
        assert_eq!(agents.len(), 3);
        // By name, in order.
        assert!(agents.windows(2).all(|pair| pair[0].name < pair[1].name));
    }

    #[test]
    fn a_bad_file_is_reported_and_does_not_hide_the_others() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("good.md"), &file("good", "d", "b"));
        write(&root.path().join("bad.md"), "---\nname: bad\n---\nb");
        write(&root.path().join("twin.md"), &file("good", "d2", "b2"));
        write(&root.path().join("notes.txt"), "not markdown");
        write(
            &root.path().join("sub/deep.md"),
            "---\nname: deep\ndescription: d\ncolor: red\n---\nb",
        );
        let (agents, notices) = discover(&[AgentFolder::new(root.path().to_path_buf(), "user")]);
        let names: Vec<&str> = agents.iter().map(|agent| agent.name.as_str()).collect();
        assert_eq!(names, ["deep", "good"]);
        assert_eq!(notices.len(), 3, "{notices:?}");
        assert!(
            notices
                .iter()
                .any(|n| n.contains("bad.md") && n.contains("no description"))
        );
        assert!(notices.iter().any(|n| n.contains("already defined")));
        assert!(
            notices
                .iter()
                .any(|n| n.contains("deep.md") && n.contains("color"))
        );
        // The first of two files in one folder (by path) wins.
        assert_eq!(agents[1].description, "d");
    }

    #[test]
    fn a_large_many_line_file_is_read_in_one_pass() {
        // A quoted description of thousands of lines, and as many repeated keys.
        let mut text = String::from("---\nname: big\ndescription: \"first");
        for line in 0..6000 {
            text.push_str(&format!("\n  line {line} of the description"));
        }
        text.push_str("\"\n");
        for _ in 0..6000 {
            text.push_str("color: red\n");
        }
        text.push_str("---\nBody\n");
        let (agent, ignored) = parse(&text, "user", Path::new("big.md")).unwrap();
        assert!(agent.description.starts_with("first line 0 of"));
        assert_eq!(agent.description.chars().count(), DESCRIPTION_CHARS);
        assert_eq!(ignored, vec!["color".to_string()]);
    }

    #[test]
    fn project_folders_that_are_links_are_found() {
        let root = tempfile::tempdir().unwrap();
        assert!(!is_linked_below(
            &root.path().join(".claude/agents"),
            root.path()
        ));
        #[cfg(unix)]
        {
            let elsewhere = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(elsewhere.path(), root.path().join(".claude")).unwrap();
            assert!(is_linked_below(
                &root.path().join(".claude/agents"),
                root.path()
            ));
        }
    }

    #[test]
    fn an_oversized_file_is_skipped() {
        let root = tempfile::tempdir().unwrap();
        let big = "x".repeat(70 * 1024);
        write(&root.path().join("big.md"), &file("big", "d", &big));
        let (agents, notices) = discover(&[AgentFolder::new(root.path().to_path_buf(), "user")]);
        assert!(agents.is_empty());
        assert!(notices[0].contains("KiB"), "{notices:?}");
    }

    #[test]
    fn the_index_lists_names_and_first_lines_only() {
        let mut agent = parse_ok(&file("reviewer", "Reviews diffs.", "SECRET BODY"));
        agent.description = format!("{}\nsecond line", "a".repeat(250));
        let text = index_lines(&[agent]);
        assert!(text.starts_with("- reviewer: aaa"), "{text}");
        assert!(text.contains("...") && !text.contains("second line"));
        assert!(!text.contains("SECRET"));
        assert_eq!(text.lines().count(), 1);
    }

    #[test]
    fn a_list_field_is_trimmed_without_blanks_and_without_repeats() {
        let text = Value::Text(" read_file, grep ,, read_file ,grep".into());
        assert_eq!(list_field("tools", text).unwrap(), ["read_file", "grep"]);
        let list = Value::List(vec!["a".into(), " ".into(), "b".into(), "a".into()]);
        assert_eq!(list_field("skills", list).unwrap(), ["a", "b"]);
        let table = Value::Map(vec![("k".into(), "v".into())]);
        assert_eq!(
            list_field("skills", table).unwrap_err(),
            "skills must be text or a list"
        );
    }

    #[test]
    fn a_file_names_a_machine_apart_from_a_models_placement() {
        let text = "---\nname: far\ndescription: d\nmachine: desk\nplacement: cpu\n---\nBody\n";
        let (agent, ignored) = parse(text, "user", Path::new("far.md")).unwrap();
        assert_eq!(agent.machine.as_deref(), Some("desk"));
        assert!(ignored.iter().any(|note| note.contains("placement")));
    }

    #[test]
    fn the_index_shortens_a_long_description_and_counts_the_agents_it_leaves_out() {
        let agent = |name: String, description: String| AgentDef {
            name,
            description,
            tools: None,
            no_tools: false,
            model: None,
            tier: None,
            skills: Vec::new(),
            namespace: None,
            prompt: "p".into(),
            harness: None,
            harness_settings: BTreeMap::new(),
            machine: None,
            origin: "user".into(),
            path: PathBuf::new(),
        };
        let long = "x".repeat(INDEX_CHARS + 5);
        let agents: Vec<AgentDef> = (0..INDEX_LIMIT + 2)
            .map(|n| agent(format!("a{n}"), format!("\n  {long}\nsecond line")))
            .collect();
        let text = index_lines(&agents);
        let expected_first = format!("- a0: {}...", "x".repeat(INDEX_CHARS));
        assert_eq!(text.lines().next(), Some(expected_first.as_str()));
        assert_eq!(text.lines().count(), INDEX_LIMIT + 1);
        assert_eq!(text.lines().last(), Some("- ... and 2 more"));
    }

    #[test]
    fn markdown_files_are_collected_down_to_the_depth_limit() {
        let dir = tempfile::tempdir().unwrap();
        let mut deep = dir.path().to_path_buf();
        for level in 0..=MAX_DEPTH + 1 {
            deep = deep.join(format!("d{level}"));
            std::fs::create_dir_all(&deep).unwrap();
            std::fs::write(deep.join("a.md"), "x").unwrap();
        }
        std::fs::write(dir.path().join("note.txt"), "x").unwrap();
        std::fs::write(dir.path().join("top.md"), "x").unwrap();
        // The top folder's file, and the `a.md` of each of the MAX_DEPTH folders below it.
        assert_eq!(count_files(dir.path()), 1 + MAX_DEPTH);
    }
}
