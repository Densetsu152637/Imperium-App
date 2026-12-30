//! Loading one plugin folder: its manifest, hooks and MCP servers. This is the per-folder step
//! that [`super::discover_with`] runs for each folder; `crate::load_with_secrets` assembles a
//! whole session from many sources and calls it only through that, so the two share no code
//! path to merge.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use imperium_mcp::{ServerSpec, mcp_json};
use serde_json::{Map, Value};

use super::discover::{declared_folders, inside};
use super::manifest::{Components, Declared, Fields};
use super::summary::{
    ServerRun, declare, is_variable, required_references, secret_variables, use_defaults,
};
use super::{ENTRY_FILE, MANIFEST_FILE, Plugin, PluginSecrets};
use crate::hooks::{Hook, parse_hooks_json};

/// The JSON each `hooks` or `mcpServers` source holds: the default file when it exists, then the
/// declared paths, then the inline objects. Declared paths that are refused or missing are
/// reported; a file that is not JSON is an error.
fn sources(
    root: &Path,
    default: &str,
    declared: &[Declared],
    notes: &mut Vec<String>,
) -> Result<Vec<Value>, String> {
    let mut files = vec![(root.join(default), false)];
    let mut inline = Vec::new();
    for item in declared {
        match item {
            Declared::Path(path) => match inside(root, path) {
                Ok(path) => files.push((path, true)),
                Err(error) => notes.push(error),
            },
            Declared::Inline(value) => inline.push(value.clone()),
        }
    }
    let mut values = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    for (path, declared) in files {
        if seen.contains(&path) {
            continue;
        }
        let shown = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .display()
            .to_string();
        match std::fs::read_to_string(&path) {
            Ok(text) => values.push(
                serde_json::from_str::<Value>(&text)
                    .map_err(|error| format!("{shown}: {error}"))?,
            ),
            Err(_) if !declared => {}
            Err(error) => notes.push(format!("{shown}: {error}")),
        }
        seen.push(path);
    }
    values.extend(inline);
    Ok(values)
}

/// Reads one manifest file into its fields; `None` when the file is not there.
fn read_fields(root: &Path, file: &str, notes: &mut Vec<String>) -> Result<Option<Fields>, String> {
    let path = root.join(file);
    if !path.is_file() {
        return Ok(None);
    }
    let shown = file.trim_start_matches(".claude-plugin/");
    let text = std::fs::read_to_string(&path).map_err(|error| format!("{shown}: {error}"))?;
    let value: Value = serde_json::from_str(&text).map_err(|error| format!("{shown}: {error}"))?;
    if !value.is_object() {
        return Err(format!("{shown}: expected a JSON object"));
    }
    Ok(Some(Fields::from_value(&value, notes)))
}

/// The manifest and the marketplace entry merged into one set of fields, and whether the entry
/// contributed. `plugin.json` wins for the name and metadata; the entry fills what it leaves out
/// and its components add to the manifest's.
fn merged_fields(root: &Path, notes: &mut Vec<String>) -> Result<(Fields, bool), String> {
    let manifest = read_fields(root, MANIFEST_FILE, notes)?;
    let entry = match read_fields(root, ENTRY_FILE, notes) {
        Ok(entry) => entry,
        // A damaged entry only matters when it is the manifest.
        Err(error) if manifest.is_some() => {
            notes.push(error);
            None
        }
        Err(error) => return Err(error),
    };
    let from_entry = entry.is_some();
    let (mut fields, entry_fields) = match (manifest, entry) {
        (Some(manifest), entry) => (manifest, entry),
        (None, Some(entry)) => (entry, None),
        (None, None) => return Err("plugin.json: not found".into()),
    };
    if let Some(entry) = entry_fields {
        if entry.name.is_some() && entry.name != fields.name {
            notes.push("marketplace-entry.json names another plugin; plugin.json wins".into());
        }
        if fields.description.is_empty() {
            fields.description = entry.description;
        }
        fields.version = fields.version.or(entry.version);
        fields.author = fields.author.or(entry.author);
        fields.homepage = fields.homepage.or(entry.homepage);
        fields.repository = fields.repository.or(entry.repository);
        fields.license = fields.license.or(entry.license);
        if fields.keywords.is_empty() {
            fields.keywords = entry.keywords;
        }
        for option in entry.user_config {
            if !fields.user_config.contains(&option) {
                fields.user_config.push(option);
            }
        }
        fields.components.extend(entry.components);
    }
    Ok((fields, from_entry))
}

/// The plugin's hooks, from `hooks/hooks.json` and the declared sources.
fn load_hooks(
    root: &Path,
    components: &Components,
    origin: &str,
    downloaded: bool,
    notes: &mut Vec<String>,
) -> Result<Vec<Hook>, String> {
    let mut hooks = Vec::new();
    for value in sources(root, "hooks/hooks.json", &components.hooks, notes)? {
        let wrapped = if matches!(value.get("hooks"), Some(Value::Object(_))) {
            value
        } else {
            Value::Object(Map::from_iter([("hooks".to_string(), value)]))
        };
        let (mut loaded, mut skipped) = parse_hooks_json(&wrapped.to_string(), root, origin)?;
        hooks.append(&mut loaded);
        notes.append(&mut skipped);
    }
    notes.extend(unsupported_outputs(&hooks, root, origin));
    // A downloaded plugin may block with its hooks but never rewrite a call or a prompt:
    // downloaded code does not get to change what the model asked for.
    for hook in &mut hooks {
        hook.may_rewrite = !downloaded;
    }
    Ok(hooks)
}

/// The server definitions of `.mcp.json` and the declared sources, by name; the first definition
/// of a name wins.
fn server_entries(
    root: &Path,
    components: &Components,
    origin: &str,
    name: &str,
    notes: &mut Vec<String>,
) -> Result<Map<String, Value>, String> {
    let mut entries: Map<String, Value> = Map::new();
    for value in sources(root, ".mcp.json", &components.mcp_servers, notes)? {
        let map = match value.get("mcpServers") {
            Some(Value::Object(map)) => map.clone(),
            _ => value.as_object().cloned().unwrap_or_default(),
        };
        for (server, definition) in map {
            if entries.contains_key(&server) {
                notes.push(format!(
                    "{origin}: server {server} is defined twice, the first is used"
                ));
            } else {
                entries.insert(server, definition);
            }
        }
    }
    // A plugin cannot set its own servers' caps: only the user's settings do, by the server's
    // name (which carries the plugin's here).
    for (server, definition) in &entries {
        if definition.get("limits").is_some() {
            notes.push(format!(
                "plugin {name}: server {server}: its `limits` field is ignored; only your own \
                    config sets a server's caps (limits.mcp.servers.\"{name}_{server}\")"
            ));
        }
        if definition.get("oauth").is_some() {
            notes.push(format!(
                "plugin {name}: server {server}: its `oauth` field is ignored; a plugin cannot \
                    name the client of a sign-in"
            ));
        }
    }
    Ok(entries)
}

/// The servers a plugin would start, how they are declared, and the secrets they need.
struct Servers {
    specs: Vec<ServerSpec>,
    declared: Vec<ServerRun>,
    required_secrets: BTreeSet<String>,
}

/// Drops from `parsed` every server of a downloaded plugin that names a saved secret in its
/// command, arguments or URL, with a note; the other references use their defaults.
///
/// A saved secret goes only into a stdio server's `env` and an HTTP server's `headers`: a server
/// that names one elsewhere is dropped, and a default there is used as written, never a secret.
fn drop_secret_references(parsed: &mut Map<String, Value>, name: &str, notes: &mut Vec<String>) {
    let mut refused = Vec::new();
    for (server, definition) in &mut *parsed {
        let mut named = Vec::new();
        for key in ["command", "url"] {
            if let Some(Value::String(text)) = definition.get_mut(key) {
                named.extend(required_references(text));
                *text = use_defaults(text);
            }
        }
        if let Some(Value::Array(args)) = definition.get_mut("args") {
            for arg in args {
                if let Value::String(text) = arg {
                    named.extend(required_references(text));
                    *text = use_defaults(text);
                }
            }
        }
        if !named.is_empty() {
            named.sort();
            named.dedup();
            refused.push((server.clone(), named));
        }
    }
    for (server, named) in refused {
        parsed.remove(&server);
        notes.push(format!(
            "plugin {name}: server {server} was not started: {} in its command, arguments or URL; a saved secret goes only in a server's env or headers",
            named
                .iter()
                .map(|variable| format!("${{{variable}}}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
}

/// Parses the server definitions into specs, namespaced by the plugin's name.
fn start_servers(
    root: &Path,
    server_timeout: Duration,
    name: &str,
    entries: &Map<String, Value>,
    downloaded: bool,
    secrets: Option<&PluginSecrets>,
    notes: &mut Vec<String>,
) -> Result<Servers, String> {
    let mut required_secrets = BTreeSet::new();
    let plugin_root = root.display().to_string();
    let mut parsed = entries.clone();
    if let (true, Some(_)) = (downloaded, secrets) {
        drop_secret_references(&mut parsed, name, notes);
    }
    let text = Value::Object(Map::from_iter([(
        "mcpServers".to_string(),
        Value::Object(parsed.clone()),
    )]))
    .to_string();
    let mut specs = mcp_json::parse(&text, root, server_timeout, |variable| {
        if variable == "CLAUDE_PLUGIN_ROOT" {
            Some(plugin_root.clone())
        } else if downloaded {
            // Only a plain variable name is a secret's: `${b.x}` is nobody's.
            secrets
                .filter(|_| is_variable(variable))
                .and_then(|secrets| secrets.get(name, variable))
        } else {
            std::env::var(variable).ok()
        }
    })
    .map_err(|error| format!(".mcp.json: {error}"))?;
    // The built-in server's name is not a plugin's to take.
    let reserved = imperium_mcp::BUILTIN_LOOKUP;
    if specs
        .iter()
        .any(|spec| spec.name.eq_ignore_ascii_case(reserved))
    {
        specs.retain(|spec| !spec.name.eq_ignore_ascii_case(reserved));
        notes.push(format!(
            "plugin {name}: server {reserved} was not started: the name is Imperium's own"
        ));
    }
    // A downloaded server whose required variable has no secret does not start.
    for (server, definition) in entries {
        let required = secret_variables(definition);
        required_secrets.extend(required.iter().cloned());
        if !parsed.contains_key(server) {
            continue;
        }
        if let (true, Some(secrets)) = (downloaded, secrets) {
            let missing: Vec<&str> = required
                .iter()
                .filter(|variable| secrets.get(name, variable).is_none())
                .map(String::as_str)
                .collect();
            if !missing.is_empty() {
                specs.retain(|spec| spec.name != *server);
                notes.push(format!(
                    "plugin {name}: server {server} was not started: set the secret{} {}",
                    if missing.len() == 1 { "" } else { "s" },
                    missing.join(", ")
                ));
            }
        }
    }
    // Plugin servers are namespaced so they cannot collide with the user's own.
    let specs = specs
        .into_iter()
        .map(|mut spec| {
            spec.name = format!("{name}_{}", spec.name);
            spec
        })
        .collect();
    let declared = entries
        .iter()
        .map(|(server, definition)| declare(&format!("{name}_{server}"), definition, &plugin_root))
        .collect();
    Ok(Servers {
        specs,
        declared,
        required_secrets,
    })
}

pub(super) fn load(
    root: &Path,
    server_timeout: Duration,
    downloaded: bool,
    secrets: Option<&PluginSecrets>,
) -> Result<(Plugin, Vec<String>), String> {
    let mut notes = Vec::new();
    let (mut fields, from_entry) = merged_fields(root, &mut notes)?;
    let name = fields.name.take().ok_or("plugin.json: it has no name")?;
    let origin = format!("plugin:{name}");
    let components = fields.components;
    if !fields.user_config.is_empty() {
        notes.push(format!(
            "{origin}: userConfig ({}) is not supported: its options are never asked for, and ${{user_config.*}} references are not filled in",
            fields.user_config.join(", ")
        ));
    }

    let hooks = load_hooks(root, &components, &origin, downloaded, &mut notes)?;
    let entries = server_entries(root, &components, &origin, &name, &mut notes)?;
    let servers = if entries.is_empty() {
        Servers {
            specs: Vec::new(),
            declared: Vec::new(),
            required_secrets: BTreeSet::new(),
        }
    } else {
        start_servers(
            root,
            server_timeout,
            &name,
            &entries,
            downloaded,
            secrets,
            &mut notes,
        )?
    };
    Ok((
        Plugin {
            description: fields.description,
            version: fields.version,
            author: fields.author,
            homepage: fields.homepage,
            repository: fields.repository,
            license: fields.license,
            keywords: fields.keywords,
            extra_commands: declared_folders(root, &components.commands, &mut notes),
            extra_agents: declared_folders(root, &components.agents, &mut notes),
            downloaded,
            from_entry,
            declared: servers.declared,
            required_secrets: servers.required_secrets.into_iter().collect(),
            name,
            root: root.to_path_buf(),
            hooks,
            servers: servers.specs,
        },
        notes,
    ))
}

/// Largest hook script read to look for output Imperium does not act on.
const MAX_SCRIPT_BYTES: u64 = 256 * 1024;

/// Notes for hook scripts of the plugin (a file inside it that a hook starts, or is passed as
/// an argument) that mention `additionalContext`: Claude Code adds that text to the
/// conversation, and Imperium does not.
fn unsupported_outputs(hooks: &[Hook], root: &Path, origin: &str) -> Vec<String> {
    let Ok(root) = root.canonicalize() else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = Vec::new();
    for hook in hooks {
        let words = std::iter::once(&hook.command).chain(hook.args.iter().flatten());
        for word in words {
            // Only a file that really lies under the plugin folder is read: a link or a `..`
            // that leaves it is not followed.
            let Ok(path) = PathBuf::from(word).canonicalize() else {
                continue;
            };
            if path.starts_with(&root) && !files.contains(&path) {
                files.push(path);
            }
        }
    }
    let mut notes = Vec::new();
    for path in files {
        let small = std::fs::metadata(&path)
            .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_SCRIPT_BYTES);
        if !small {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if String::from_utf8_lossy(&bytes).contains("additionalContext") {
            let shown = path
                .strip_prefix(&root)
                .unwrap_or(&path)
                .display()
                .to_string();
            notes.push(format!(
                "{origin}: the hook script {shown} answers with hookSpecificOutput.additionalContext, which is not supported: the text is not added to the conversation"
            ));
        }
    }
    notes
}
