use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use imperium_policy::old_runtime;
use toml::{Table, Value};

use crate::Paths;
use crate::settings::{DEFAULTS, Settings};

mod server_caps;
use server_caps::without_inline_server_caps;

const ENV_PREFIX: &str = "IMPERIUM_";
const ENV_SEPARATOR: &str = "__";

/// Which layer set a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Default,
    User(PathBuf),
    /// The file the desktop app writes model settings to.
    App(PathBuf),
    Project(PathBuf),
    Environment(String),
}

impl Source {
    /// The layer's kind without its location: `default`, `user`, `app`, `project`, or `env`.
    pub fn kind(&self) -> &'static str {
        match self {
            Source::Default => "default",
            Source::User(_) => "user",
            Source::App(_) => "app",
            Source::Project(_) => "project",
            Source::Environment(_) => "env",
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::Default => write!(f, "built-in default"),
            Source::User(path) => write!(f, "user config {}", path.display()),
            Source::App(path) => write!(f, "app settings {}", path.display()),
            Source::Project(path) => write!(f, "project config {}", path.display()),
            Source::Environment(var) => write!(f, "environment variable {var}"),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("could not read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{origin} is not valid TOML: {source}")]
    Parse {
        origin: Source,
        source: Box<toml::de::Error>,
    },
    #[error("invalid configuration: {0}")]
    Invalid(Box<toml::de::Error>),
    #[error("invalid configuration: {0}")]
    Inconsistent(String),
}

/// One configuration layer and where it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    source: Source,
    table: Table,
}

impl Layer {
    pub fn new(source: Source, table: Table) -> Self {
        Layer { source, table }
    }

    pub fn source(&self) -> &Source {
        &self.source
    }

    pub fn table(&self) -> &Table {
        &self.table
    }

    pub fn defaults() -> Self {
        let table = DEFAULTS
            .parse()
            .expect("built-in defaults are valid TOML (covered by tests)");
        Layer::new(Source::Default, table)
    }

    /// Reads a TOML file as a layer. A missing file is not an error: it yields `None`.
    pub fn from_file(path: &Path, source: Source) -> Result<Option<Self>, ConfigError> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(ConfigError::Read {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };
        let table = text.parse().map_err(|error| ConfigError::Parse {
            origin: source.clone(),
            source: Box::new(error),
        })?;
        Ok(Some(Layer::new(source, table)))
    }

    /// Turns `IMPERIUM_<SECTION>__<KEY>=value` variables into one layer each, in name order.
    /// Values are read as TOML (`8080`, `true`, `["a"]`) and fall back to plain strings.
    /// Variables without the `__` separator, such as `IMPERIUM_HOME`, are not configuration.
    pub fn from_env(vars: impl IntoIterator<Item = (String, String)>) -> Vec<Self> {
        let mut vars: Vec<_> = vars
            .into_iter()
            .filter_map(|(name, raw)| {
                let path = name.strip_prefix(ENV_PREFIX)?;
                if !path.contains(ENV_SEPARATOR) {
                    return None;
                }
                let keys: Vec<String> = path
                    .split(ENV_SEPARATOR)
                    .map(str::to_ascii_lowercase)
                    .collect();
                Some((name, keys, raw))
            })
            .collect();
        vars.sort_by(|a, b| a.0.cmp(&b.0));
        vars.into_iter()
            .map(|(name, keys, raw)| {
                Layer::new(
                    Source::Environment(name),
                    nested_table(&keys, parse_env_value(&raw)),
                )
            })
            .collect()
    }
}

fn parse_env_value(raw: &str) -> Value {
    format!("value = {raw}")
        .parse::<Table>()
        .ok()
        .and_then(|mut table| table.remove("value"))
        .unwrap_or_else(|| Value::String(raw.to_string()))
}

fn nested_table(keys: &[String], leaf: Value) -> Table {
    let (last, parents) = keys.split_last().expect("split on a separator yields keys");
    let mut table = Table::from_iter([(last.clone(), leaf)]);
    for key in parents.iter().rev() {
        table = Table::from_iter([(key.clone(), Value::Table(table))]);
    }
    table
}

/// The merged configuration with the origin of every leaf value.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    merged: Table,
    origins: BTreeMap<String, Source>,
    warnings: Vec<String>,
    /// The layers merged, in order, so a caller can rebuild with one of them replaced.
    layers: Vec<Layer>,
}

/// A value and, for a leaf, the layer that set it. Tables mix origins and have none.
#[derive(Debug, Clone, PartialEq)]
pub struct Explained<'a> {
    pub value: &'a Value,
    pub source: Option<&'a Source>,
}

impl Config {
    /// Merges layers in order: later layers override earlier ones key by key; arrays and
    /// other non-table values are replaced whole.
    pub fn from_layers(layers: impl IntoIterator<Item = Layer>) -> Self {
        let mut warnings = Vec::new();
        let layers: Vec<Layer> = layers
            .into_iter()
            .map(|layer| without_inline_server_caps(layer, &mut warnings))
            .map(under_new_names)
            .collect();
        let mut config = Config {
            merged: Table::new(),
            origins: BTreeMap::new(),
            warnings,
            layers: layers.clone(),
        };
        for layer in layers.clone() {
            merge_into(
                &mut config.merged,
                layer.table,
                "",
                &layer.source,
                &mut config.origins,
            );
        }
        config.drop_url_server_caps();
        config.alias_profile_keys(&layers);
        config
    }

    /// `profile.select` and `profile.offered` are the new names of the `harness` keys. The name
    /// set by the higher layer wins, the new one within a layer (with a warning when both are
    /// set), and both names then read the same value.
    fn alias_profile_keys(&mut self, layers: &[Layer]) {
        for leaf in ["select", "offered"] {
            let (old_key, new_key) = (format!("harness.{leaf}"), format!("profile.{leaf}"));
            let get =
                |merged: &Table, table: &str| merged.get(table)?.as_table()?.get(leaf).cloned();
            // The last layer that sets a name; `None` sorts below every layer.
            let rank = |table: &str| {
                layers.iter().rposition(|layer| {
                    (layer.table.get(table).and_then(Value::as_table))
                        .is_some_and(|keys| keys.contains_key(leaf))
                })
            };
            let old_wins = rank("harness") > rank("profile");
            let pair = (get(&self.merged, "profile"), get(&self.merged, "harness"));
            let (value, from, table, to) = match pair {
                (Some(new), old) => {
                    let both_set = old.is_some()
                        && [&old_key, &new_key].iter().all(|key| {
                            !matches!(self.origins.get(*key), None | Some(Source::Default))
                        });
                    if both_set {
                        let used = if old_wins { &old_key } else { &new_key };
                        self.warnings.push(format!(
                            "{old_key} and {new_key} are both set: {used} is used"
                        ));
                    }
                    match old {
                        Some(old) if old_wins => (old, old_key, "profile", new_key),
                        _ => (new, new_key, "harness", old_key),
                    }
                }
                (None, Some(old)) => (old, old_key, "profile", new_key),
                (None, None) => continue,
            };
            let Value::Table(into) = self
                .merged
                .entry(table)
                .or_insert_with(|| Value::Table(Table::new()))
            else {
                continue;
            };
            into.insert(leaf.to_string(), value);
            if let Some(source) = self.origins.get(&from).cloned() {
                self.origins.insert(to, source);
            }
        }
    }

    /// Looks up a dotted key such as `daemon.port`, written as TOML writes one: a part may be
    /// quoted, so a local model whose id holds a dot is
    /// `runtime.llamacpp.models."Qwen3.5-9B-Q8_0".context`.
    pub fn explain(&self, key: &str) -> Option<Explained<'_>> {
        let parts = key_parts(key)?;
        let (first, rest) = parts.split_first()?;
        let mut value = self.merged.get(first)?;
        for part in rest {
            value = value.as_table()?.get(part)?;
        }
        Some(Explained {
            value,
            source: self.origins.get(&parts.join(".")),
        })
    }

    /// Parts of the app's settings file that were left out because they were invalid.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// The layers this configuration merged, invalid app entries already left out. With
    /// [`replace_app_layer`], a caller rebuilds these settings with another app file without
    /// reading the other files again.
    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }

    /// What [`Self::settings`] leaves out because a secret reference names another owner's
    /// secret (see `Settings::drop_foreign_secret_references`), one line per entry, so the user is
    /// told why a connector turned off or a key disappeared. Empty when the settings do not parse.
    pub fn secret_reference_warnings(&self) -> Vec<String> {
        let Ok(mut settings) = Value::Table(self.merged.clone()).try_into::<Settings>() else {
            return Vec::new();
        };
        settings.apply_overrides();
        settings.drop_foreign_secret_references()
    }

    /// The warning for a `[media.image]` that [`Self::settings`] ignores.
    fn media_warning(&self) -> Option<String> {
        let settings: Settings = Value::Table(self.merged.clone()).try_into().ok()?;
        let mut media = settings.media;
        media.drop_unsupported_image()
    }

    /// What [`Self::settings`] ignores in the worktree settings because a value would be
    /// refused (see `WorktreeSettings::drop_invalid`), one line per value. Empty when the
    /// settings do not parse.
    pub fn worktree_warnings(&self) -> Vec<String> {
        let Ok(mut settings) = Value::Table(self.merged.clone()).try_into::<Settings>() else {
            return Vec::new();
        };
        settings.apply_overrides();
        let mut warnings: Vec<String> = settings
            .sessions
            .drop_invalid_worktree_dir()
            .into_iter()
            .collect();
        warnings.extend(settings.worktrees.drop_invalid());
        warnings
    }

    /// The warning for a `sessions.worktree_dir` that a non-default `worktrees.location`
    /// supersedes (`WorktreeSettings::superseded_worktree_dir`). Kept apart from
    /// [`Self::worktree_warnings`], which a write refuses to add to: setting
    /// `worktrees.location` while the old key is still there is allowed, and only reported.
    pub fn superseded_worktree_warnings(&self) -> Vec<String> {
        let Ok(settings) = self.settings() else {
            return Vec::new();
        };
        settings
            .worktrees
            .superseded_worktree_dir(&settings.sessions)
            .into_iter()
            .collect()
    }

    /// [`Self::settings`], except that a worktree setting that would be ignored with a warning
    /// is an error instead: for checking a value as it is written.
    pub fn settings_strict(&self) -> Result<Settings, ConfigError> {
        self.settings_with(true)
    }

    pub fn settings(&self) -> Result<Settings, ConfigError> {
        self.settings_with(false)
    }

    fn settings_with(&self, strict: bool) -> Result<Settings, ConfigError> {
        let mut settings: Settings = Value::Table(self.merged.clone())
            .try_into()
            .map_err(|error| ConfigError::Invalid(Box::new(error)))?;
        settings.apply_overrides();
        // Reported once, by `load`, in `warnings`.
        let _ = settings.drop_foreign_secret_references();
        if !strict {
            let _ = settings.sessions.drop_invalid_worktree_dir();
            let _ = settings.worktrees.drop_invalid();
            let _ = settings.media.drop_unsupported_image();
        }
        // `isolation.tier` unset anywhere: the daemon resolves the default by probing the OS tier.
        settings.isolation.tier_unset = !self
            .merged
            .get("isolation")
            .and_then(Value::as_table)
            .is_some_and(|isolation| isolation.contains_key("tier"));
        // `models.local.enabled` unset anywhere: off, unless local models were set up before the
        // switch existed. The built-in defaults leave it unset on purpose.
        let explicit = self
            .merged
            .get("models")
            .and_then(Value::as_table)
            .and_then(|models| models.get("local"))
            .and_then(Value::as_table)
            .is_some_and(|local| local.contains_key("enabled"));
        // Once migrated, unset means off; before, it follows older local setup (see
        // `migrate_local_switch`, which the daemon runs at its first start).
        if !explicit && !settings.models.local.migrated {
            settings.models.local.enabled = settings.has_local_setup();
        }
        settings.validate().map_err(ConfigError::Inconsistent)?;
        Ok(settings)
    }
}

fn merge_into(
    target: &mut Table,
    layer: Table,
    prefix: &str,
    source: &Source,
    origins: &mut BTreeMap<String, Source>,
) {
    for (key, incoming) in layer {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match (target.get_mut(&key), incoming) {
            (Some(Value::Table(existing)), Value::Table(incoming)) => {
                merge_into(existing, incoming, &path, source, origins);
            }
            (_, incoming) => {
                origins.retain(|existing, _| !is_at_or_below(existing, &path));
                record_leaves(&incoming, &path, source, origins);
                target.insert(key, incoming);
            }
        }
    }
}

/// The parts of a dotted TOML key (`a.b`, `a."b.c"`), unquoted; `None` when it does not read as
/// one.
pub fn key_parts(key: &str) -> Option<Vec<String>> {
    let parsed = toml_edit::Key::parse(key).ok()?;
    Some(parsed.iter().map(|part| part.get().to_owned()).collect())
}

/// A local model's own setting, `runtime.llamacpp.models."<id>".<setting>` (the id quoted or
/// not), as the id and the setting. Such keys are not in the settings table: they are saved in
/// the app file, as the model dialog saves them.
pub fn local_model_key(key: &str) -> Option<(String, String)> {
    match key_parts(key)?.as_slice() {
        [runtime, llamacpp, models, id, setting]
            if runtime == "runtime" && llamacpp == "llamacpp" && models == "models" =>
        {
            Some((id.clone(), setting.clone()))
        }
        _ => None,
    }
}

fn is_at_or_below(key: &str, path: &str) -> bool {
    key == path
        || key
            .strip_prefix(path)
            .is_some_and(|rest| rest.starts_with('.'))
}

fn record_leaves(
    value: &Value,
    path: &str,
    source: &Source,
    origins: &mut BTreeMap<String, Source>,
) {
    match value {
        Value::Table(table) => {
            for (key, child) in table {
                record_leaves(child, &format!("{path}.{key}"), source, origins);
            }
        }
        _ => {
            origins.insert(path.to_string(), source.clone());
        }
    }
}

/// `layer` with the names Cursus had before ([`imperium_policy::old_runtime`]) read as the new
/// ones: the table under `[runtime]`, and the model specs under `models` and `routing`. A key the
/// layer sets under both names keeps the value of the new one.
fn under_new_names(mut layer: Layer) -> Layer {
    if let Some(Value::Table(runtime)) = layer.table.get_mut("runtime")
        && let Some(old) = runtime.remove(old_runtime::NAME)
    {
        match (runtime.get_mut(old_runtime::NEW_NAME), old) {
            (None, old) => {
                runtime.insert(old_runtime::NEW_NAME.to_string(), old);
            }
            (Some(Value::Table(new)), Value::Table(old)) => {
                for (key, value) in old {
                    new.entry(key).or_insert(value);
                }
            }
            _ => {}
        }
    }
    if let Some(Value::Table(models)) = layer.table.get_mut("models")
        && let Some(Value::Table(overrides)) = models.get_mut("overrides")
    {
        let old: Vec<(String, String)> = overrides
            .keys()
            .filter_map(|id| Some((id.clone(), old_runtime::renamed_spec(id)?)))
            .collect();
        for (id, renamed) in old {
            if let Some(value) = overrides.remove(&id) {
                overrides.entry(renamed).or_insert(value);
            }
        }
    }
    for section in ["models", "routing"] {
        if let Some(value) = layer.table.get_mut(section) {
            rename_specs(value);
        }
    }
    layer
}

/// Rewrites every model spec in `value` that starts with the old prefix.
fn rename_specs(value: &mut Value) {
    match value {
        Value::String(spec) => {
            if let Some(renamed) = old_runtime::renamed_spec(spec) {
                *spec = renamed;
            }
        }
        Value::Array(values) => values.iter_mut().for_each(rename_specs),
        Value::Table(table) => {
            for (_, value) in table.iter_mut() {
                rename_specs(value);
            }
        }
        _ => {}
    }
}

/// The sections of the app layer that hold one entry per model.
const APP_SECTIONS: [&[&str]; 2] = [&["runtime", "llamacpp", "models"], &["models", "overrides"]];

/// Reads every layer for a user in order. A project directory's `.imperium` files are not
/// layers: they are reported in `warnings` and applied only through [`crate::EnvironmentConfig`].
/// An app settings file that is not valid TOML is skipped with a warning.
fn read_layers(
    paths: &Paths,
    project: Option<&Path>,
    env: impl IntoIterator<Item = (String, String)>,
    warnings: &mut Vec<String>,
) -> Result<Vec<Layer>, ConfigError> {
    let mut layers = vec![Layer::defaults()];
    let user = paths.user_config_file();
    layers.extend(
        Layer::from_file(&user, Source::User(user.clone()))?
            .map(|layer| without_environment_only(layer, warnings)),
    );
    // A project's files belong to its repository, so they are never merged as settings: they
    // could name workflow packs or servers to trust, or loosen anything. They can only narrow
    // ([`crate::EnvironmentConfig`]), which is checked against the settings built here.
    if let Some(project) = project {
        for name in crate::ENVIRONMENT_CONFIG_FILES {
            let file = project.join(".imperium").join(name);
            if file.exists() {
                warnings.push(format!(
                    "{} is not merged into the settings: a project's file can only narrow your \
                     settings (see imperium env config)",
                    file.display()
                ));
            }
        }
    }
    let app = paths.app_models_file();
    match Layer::from_file(&app, Source::App(app.clone())) {
        Ok(layer) => layers.extend(layer.map(|layer| {
            let layer = without_user_only(without_environment_only(layer, warnings), warnings);
            without_schedules(layer, warnings)
        })),
        Err(error @ ConfigError::Parse { .. }) => {
            warnings.push(format!("ignored the app settings file: {error}"));
        }
        Err(error) => return Err(error),
    }
    let env: Vec<(String, String)> = env.into_iter().collect();
    let spawned = env.iter().any(|(name, _)| name == SPAWNED_MARK);
    let mut variables = without_escalation_variables(Layer::from_env(env), warnings);
    variables = variables
        .into_iter()
        .map(|layer| without_schedules(layer, warnings))
        .collect();
    if spawned {
        variables = without_user_only_variables(variables, warnings);
    }
    layers.extend(narrow_limits(&layers, variables, warnings));
    Ok(layers)
}

/// The `IMPERIUM_*` layers without the `escalation.*` keys, each one named in `warnings`: an
/// environment variable cannot bind escalation, whoever started the process (a variable is
/// inherited by anything the daemon starts, so it is not the user's own word).
fn without_escalation_variables(variables: Vec<Layer>, warnings: &mut Vec<String>) -> Vec<Layer> {
    variables
        .into_iter()
        .filter(|layer| {
            let Source::Environment(name) = &layer.source else {
                return true;
            };
            let key = name
                .strip_prefix(ENV_PREFIX)
                .unwrap_or(name)
                .split(ENV_SEPARATOR)
                .map(str::to_ascii_lowercase)
                .collect::<Vec<_>>()
                .join(".");
            if key != "escalation" && !key.starts_with("escalation.") {
                return true;
            }
            warnings.push(format!(
                "environment variable {name}: ignored {key}: escalation is bound only from your \
                 own config.toml, never from the environment"
            ));
            false
        })
        .collect()
}

/// What every command the daemon starts for an agent carries in its environment (as
/// `imperium-tools`' `SPAWNED_MARK`). A daemon started on demand by such a command inherits it,
/// with whatever `IMPERIUM_*` variables the agent set.
const SPAWNED_MARK: &str = "IMPERIUM_SPAWNED_BY_DAEMON";

/// The `IMPERIUM_*` layers of a process that carries [`SPAWNED_MARK`] (a daemon or a CLI an
/// agent's command started), without those that set a setting only the user changes
/// (`imperium_policy::settings::user_only`), each one named in `warnings`: an agent could
/// otherwise start the daemon with `IMPERIUM_PERMISSIONS__MODE=full` or
/// `IMPERIUM_DAEMON__SERVER=true` and widen what it may do. `limits.*` and `hardware.ram_mb` stay,
/// since [`narrow_limits`] lets a variable only lower them. Best effort: the mark is read from
/// the environment, which an agent's command can unset first; no process ancestry is checked.
fn without_user_only_variables(variables: Vec<Layer>, warnings: &mut Vec<String>) -> Vec<Layer> {
    variables
        .into_iter()
        .filter(|layer| {
            let Source::Environment(name) = &layer.source else {
                return true;
            };
            let key = name
                .strip_prefix(ENV_PREFIX)
                .unwrap_or(name)
                .split(ENV_SEPARATOR)
                .map(str::to_ascii_lowercase)
                .collect::<Vec<_>>()
                .join(".");
            let narrowed =
                key == "limits" || key.starts_with("limits.") || key == "hardware.ram_mb";
            if narrowed || !imperium_policy::settings::user_only(&key) {
                return true;
            }
            warnings.push(format!(
                "environment variable {name}: ignored {key}: this process was started by a \
                 command an agent ran ({SPAWNED_MARK} is set), so a variable may not change a \
                 setting only you change; set it in your config.toml or from your own terminal"
            ));
            false
        })
        .collect()
}

/// `IMPERIUM_LIMITS__*` variables may only lower a cap: an on-demand daemon can inherit the
/// environment of whatever started it (an `.mcp.json` `env` block, an agent's command), so a
/// higher value is dropped and named in `warnings`, as `config explain` shows them.
fn narrow_limits(user_layers: &[Layer], env: Vec<Layer>, warnings: &mut Vec<String>) -> Vec<Layer> {
    let sets_ram = |layer: &Layer| {
        section(&layer.table, &["hardware"]).is_some_and(|hardware| hardware.contains_key("ram_mb"))
    };
    if !env
        .iter()
        .any(|layer| layer.table.contains_key("limits") || sets_ram(layer))
    {
        return env;
    }
    let merged = Config::from_layers(user_layers.to_vec()).merged;
    let base: crate::LimitsSettings = merged
        .get("limits")
        .and_then(|limits| limits.clone().try_into().ok())
        .unwrap_or_default();
    let ram = crate::ram_for(
        section(&merged, &["hardware"])
            .and_then(|hardware| hardware.get("ram_mb"))
            .and_then(Value::as_integer)
            .and_then(|mb| u64::try_from(mb).ok()),
    );
    env.into_iter()
        .map(|mut layer| {
            if let Source::Environment(name) = layer.source.clone() {
                // `hardware.ram_mb` is the memory every `auto` cap is a share of: a variable may
                // only say there is less of it.
                if let Some(hardware) = section_mut(&mut layer.table, &["hardware"])
                    && let Some(value) = hardware.get("ram_mb")
                {
                    let lower = value
                        .as_integer()
                        .and_then(|mb| u64::try_from(mb).ok())
                        .is_some_and(|mb| mb.saturating_mul(1 << 20) <= ram);
                    if !lower {
                        hardware.remove("ram_mb");
                        warnings.push(format!(
                            "environment variable {name}: hardware.ram_mb was ignored: a                              variable may only lower the memory the caps are a share of"
                        ));
                    }
                    if hardware.is_empty() {
                        layer.table.remove("hardware");
                    }
                }
                crate::limits::narrow_environment(&base, ram, &mut layer.table, &name, warnings);
            }
            layer
        })
        .filter(|layer| !layer.table.is_empty())
        .collect()
}

/// Loads every layer for a user and, optionally, a project directory. Entries of the app
/// settings file that do not validate are dropped and listed in [`Config::warnings`].
pub fn load(
    paths: &Paths,
    project: Option<&Path>,
    env: impl IntoIterator<Item = (String, String)>,
) -> Result<Config, ConfigError> {
    let mut warnings = Vec::new();
    let layers = read_layers(paths, project, env, &mut warnings)?;
    let layers = drop_invalid_app_entries(layers, &mut warnings);
    let mut config = Config::from_layers(layers);
    warnings.append(&mut config.warnings);
    warnings.extend(config.secret_reference_warnings());
    warnings.extend(config.worktree_warnings());
    warnings.extend(config.superseded_worktree_warnings());
    warnings.extend(config.media_warning());
    config.warnings = warnings;
    Ok(config)
}

/// The layers [`load`] would merge, with the app layer exactly as written, so a caller can
/// validate a candidate app file strictly with [`replace_app_layer`].
pub fn load_layers(
    paths: &Paths,
    project: Option<&Path>,
    env: impl IntoIterator<Item = (String, String)>,
) -> Result<Vec<Layer>, ConfigError> {
    read_layers(paths, project, env, &mut Vec::new())
}

/// `layers` with the app layer replaced by `table` (added before the environment layers when
/// there is none).
pub fn replace_app_layer(mut layers: Vec<Layer>, file: PathBuf, table: Table) -> Vec<Layer> {
    let layer = Layer::new(Source::App(file), table);
    match layers
        .iter()
        .position(|layer| matches!(layer.source, Source::App(_)))
    {
        Some(index) => layers[index] = layer,
        None => {
            let at = layers
                .iter()
                .position(|layer| matches!(layer.source, Source::Environment(_)))
                .unwrap_or(layers.len());
            layers.insert(at, layer);
        }
    }
    layers
}

/// Settings read only from the environment (`IMPERIUM_…`), never from a file: `daemon.server`.
/// Server mode opens the calls that only the user may make on a desktop to every token holder
/// (nobody can be told from a person there), so a file an agent could write, or `config.set`,
/// turning it on would let that agent restart the daemon as a server and approve its own work.
/// The server image sets it in the environment.
pub(crate) const ENVIRONMENT_ONLY_SETTINGS: &[&str] = &["daemon.server"];

/// Settings read only from the user's own `config.toml` and the environment, never from the app
/// settings file (which the desktop app and `config.set` write, and an agent's command can reach)
/// or a project's files (which are not layers at all): where secrets are kept, where the
/// GitHub token comes from, where the local socket's folder is (a socket in a folder an
/// agent chose would put the daemon's endpoint file, and its token, where a command can read it),
/// and the remote TLS listener (an agent turning it on, or naming its token secret, would open
/// the daemon to the network).
pub(crate) const USER_ONLY_SETTINGS: &[&str] = &[
    "secrets.store",
    "secrets.directory",
    "github.token_source",
    "daemon.socket_dir",
    // The escalation binding (a takeover of a task that keeps being rejected): only the user's own
    // config.toml binds it, and not the environment either (`without_escalation_variables`).
    "escalation.profile",
    "escalation.kinds",
    "escalation.threshold",
    // The whole table, so a key added to it later is covered too.
    "remote.tls",
    // Opening a listener, and naming a program to run.
    "pool.worker.listen",
    "pool.worker.allow_lan",
    "editor.lang.servers",
    // What widens a permission mode, the browser's reach, or lets another computer in.
    "permissions.disable_bypass_mode",
    "permissions.disable_auto_mode",
    "browser.cookies",
    "browser.diagnostics",
    "handover.accept",
    "handover.marker_file",
    "handover.files",
    "eval.suites",
];

/// `layer` without `[[schedules]]`: work that runs unattended is read only from the user's own
/// configuration file.
fn without_schedules(mut layer: Layer, warnings: &mut Vec<String>) -> Layer {
    if layer.table.remove("schedules").is_some() {
        warnings.push(format!(
            "{}: ignored schedules: they are read only from your own config.toml",
            layer.source
        ));
    }
    layer
}

/// `layer` without the [`USER_ONLY_SETTINGS`], each one it held named in `warnings`.
fn without_user_only(layer: Layer, warnings: &mut Vec<String>) -> Layer {
    without_keys(
        layer,
        USER_ONLY_SETTINGS,
        |_| "read only from your own config.toml and the environment".to_string(),
        warnings,
    )
}

/// `layer` without the [`ENVIRONMENT_ONLY_SETTINGS`], each one it held named in `warnings`.
fn without_environment_only(layer: Layer, warnings: &mut Vec<String>) -> Layer {
    without_keys(
        layer,
        ENVIRONMENT_ONLY_SETTINGS,
        |key| {
            format!(
                "read only from the environment (IMPERIUM_{}), never from a file",
                key.to_ascii_uppercase().replace('.', "__")
            )
        },
        warnings,
    )
}

fn without_keys(
    mut layer: Layer,
    keys: &[&str],
    why: impl Fn(&str) -> String,
    warnings: &mut Vec<String>,
) -> Layer {
    for key in keys {
        let (path, leaf) = key.rsplit_once('.').expect("a dotted key");
        let parts: Vec<&str> = path.split('.').collect();
        if let Some(table) = section_mut(&mut layer.table, &parts)
            && table.remove(leaf).is_some()
        {
            warnings.push(format!(
                "{}: ignored {key}: it is {}",
                layer.source,
                why(key)
            ));
        }
    }
    layer
}

fn section<'a>(table: &'a Table, path: &[&str]) -> Option<&'a Table> {
    let mut table = table;
    for key in path {
        table = table.get(*key)?.as_table()?;
    }
    Some(table)
}

fn section_mut<'a>(table: &'a mut Table, path: &[&str]) -> Option<&'a mut Table> {
    let mut table = table;
    for key in path {
        table = table.get_mut(*key)?.as_table_mut()?;
    }
    Some(table)
}

/// A table holding only `id = value` under `path`.
fn single_entry(path: &[&str], id: &str, value: Value) -> Table {
    let mut table = Table::from_iter([(id.to_string(), value)]);
    for key in path.iter().rev() {
        table = Table::from_iter([((*key).to_string(), Value::Table(table))]);
    }
    table
}

/// Removes the entries of the app layer that fail validation on their own against the other
/// layers, so one bad entry never stops the daemon or discards the good ones.
fn drop_invalid_app_entries(layers: Vec<Layer>, warnings: &mut Vec<String>) -> Vec<Layer> {
    let Some(index) = layers
        .iter()
        .position(|layer| matches!(layer.source, Source::App(_)))
    else {
        return layers;
    };
    let mut baseline = layers.clone();
    let app = baseline.remove(index);
    // When the rest is invalid, the error belongs to the caller, not to the app's entries.
    if Config::from_layers(baseline.clone()).settings().is_err() {
        return layers;
    }
    let mut kept = app.table.clone();
    for path in APP_SECTIONS {
        let Some(entries) = section(&app.table, path) else {
            continue;
        };
        for (id, value) in entries {
            let mut test = baseline.clone();
            test.insert(
                index,
                Layer::new(app.source.clone(), single_entry(path, id, value.clone())),
            );
            if let Err(error) = Config::from_layers(test).settings() {
                warnings.push(format!(
                    "{}: ignored {}.{id:?}: {error}",
                    app.source,
                    path.join(".")
                ));
                if let Some(entries) = section_mut(&mut kept, path) {
                    entries.remove(id);
                }
            }
        }
    }
    let mut layers = layers;
    layers[index] = Layer::new(app.source, kept);
    layers
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{
        EffectiveWorktreeLocation, WorktreeCleanup, WorktreeLocation, WorktreeMode,
    };

    fn layer(source: Source, text: &str) -> Layer {
        Layer::new(source, text.parse().unwrap())
    }

    #[test]
    fn an_isolation_tier_no_layer_sets_is_marked_unset() {
        let fresh = Config::from_layers([Layer::defaults()]).settings().unwrap();
        assert!(fresh.isolation.tier_unset);
        assert_eq!(fresh.isolation.tier, "policy");
        // Another `[isolation]` key leaves the tier unset.
        let network = Config::from_layers([
            Layer::defaults(),
            layer(Source::User("u".into()), "[isolation]\nnetwork = false"),
        ])
        .settings()
        .unwrap();
        assert!(network.isolation.tier_unset);
        for set in [
            layer(Source::User("u".into()), "[isolation]\ntier = 'policy'"),
            layer(Source::User("u".into()), "[isolation]\ntier = 'os'"),
        ] {
            let settings = Config::from_layers([Layer::defaults(), set])
                .settings()
                .unwrap();
            assert!(!settings.isolation.tier_unset);
        }
        let from_env = Config::from_layers(std::iter::once(Layer::defaults()).chain(
            Layer::from_env([("IMPERIUM_ISOLATION__TIER".to_string(), "policy".to_string())]),
        ))
        .settings()
        .unwrap();
        assert!(!from_env.isolation.tier_unset);
        // Settings built without a configuration count as set: nothing else is probed.
        assert!(!crate::settings::IsolationSettings::default().tier_unset);
    }

    #[test]
    fn later_layers_override_earlier_ones_key_by_key() {
        let user = Source::User("u.toml".into());
        let config = Config::from_layers([
            layer(Source::Default, "[daemon]\nport = 0\nhost = 'local'"),
            layer(user.clone(), "[daemon]\nport = 9000"),
        ]);

        let port = config.explain("daemon.port").unwrap();
        assert_eq!(port.value, &Value::Integer(9000));
        assert_eq!(port.source, Some(&user));

        let host = config.explain("daemon.host").unwrap();
        assert_eq!(host.source, Some(&Source::Default));

        let section = config.explain("daemon").unwrap();
        assert!(section.value.is_table());
        assert_eq!(section.source, None);
        assert!(config.explain("daemon.missing").is_none());
    }

    /// Escalation is bound only from the user's own `config.toml`: the app settings file, an
    /// environment variable (the user's own shell included) and a project's files cannot bind it,
    /// and each says so. Nothing is bound by default.
    #[test]
    fn escalation_is_bound_only_from_the_users_own_config_file() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        let unbound = load(&paths, None, []).unwrap();
        let settings = unbound.settings().unwrap();
        assert!(!settings.escalation.bound());
        assert_eq!(settings.escalation.kinds, ["critic_rejected"]);
        assert_eq!(settings.escalation.threshold, 2);

        let bound_elsewhere = "[escalation]
profile = 'consul'
kinds = ['tool_failed']
threshold = 3
";
        std::fs::write(paths.app_models_file(), bound_elsewhere).unwrap();
        let project = home.path().join("project");
        std::fs::create_dir_all(project.join(".imperium")).unwrap();
        std::fs::write(
            project.join(".imperium").join("config.toml"),
            bound_elsewhere,
        )
        .unwrap();
        let variables = [
            ("IMPERIUM_ESCALATION__PROFILE", "'consul'"),
            ("IMPERIUM_ESCALATION__THRESHOLD", "3"),
        ]
        .map(|(name, value)| (name.to_string(), value.to_string()));
        for vars in [variables.to_vec(), Vec::new()] {
            let config = load(&paths, Some(&project), vars).unwrap();
            assert!(!config.settings().unwrap().escalation.bound());
            assert!(config.explain("escalation.profile").is_none());
        }
        let config = load(&paths, Some(&project), variables.clone()).unwrap();
        let warnings = config.warnings().join(
            "
",
        );
        assert!(warnings.contains("models.toml") || warnings.contains("escalation.profile"));
        assert!(
            warnings.contains("IMPERIUM_ESCALATION__PROFILE"),
            "{warnings}"
        );
        assert!(warnings.contains("is not merged"), "{warnings}");
        // An agent's process (the spawn mark) gets the same.
        let mut marked = variables.to_vec();
        marked.push(("IMPERIUM_SPAWNED_BY_DAEMON".into(), "1".into()));
        let config = load(&paths, None, marked).unwrap();
        assert!(!config.settings().unwrap().escalation.bound());

        // The user's own file binds it.
        std::fs::write(paths.user_config_file(), bound_elsewhere).unwrap();
        let config = load(&paths, None, variables).unwrap();
        let escalation = config.settings().unwrap().escalation;
        assert_eq!(escalation.profile, "consul");
        assert_eq!(escalation.kinds, ["tool_failed"]);
        assert_eq!(escalation.threshold, 3);
        // A kind that does not exist, or a threshold out of range, is refused.
        for bad in [
            "[escalation]
kinds = ['everything']
",
            "[escalation]
threshold = 0
",
            "[escalation]
threshold = 11
",
            "[escalation]
profile = 'consul'
kinds = []
",
        ] {
            std::fs::write(paths.user_config_file(), bad).unwrap();
            assert!(load(&paths, None, []).unwrap().settings().is_err(), "{bad}");
        }
    }

    /// A local model's own setting is explained by its key, the id quoted or not; the pilot's
    /// `config explain runtime.llamacpp.models."<id>".context` was refused.
    #[test]
    fn a_per_model_key_is_explained_with_its_id_quoted_or_not() {
        let app = Source::App("models.toml".into());
        let config = Config::from_layers([layer(
            app.clone(),
            "[runtime.llamacpp.models.\"Qwen3.5-9B\"]
context = 4096
             [runtime.llamacpp.models.Coder]
slots = 2",
        )]);
        let dotted = config
            .explain(r#"runtime.llamacpp.models."Qwen3.5-9B".context"#)
            .unwrap();
        assert_eq!(dotted.value, &Value::Integer(4096));
        assert_eq!(dotted.source, Some(&app));
        for key in [
            "runtime.llamacpp.models.Coder.slots",
            r#"runtime.llamacpp.models."Coder".slots"#,
        ] {
            let plain = config.explain(key).unwrap();
            assert_eq!(plain.value, &Value::Integer(2), "{key}");
            assert_eq!(plain.source, Some(&app), "{key}");
        }
        assert!(
            config
                .explain("runtime.llamacpp.models.\"unclosed")
                .is_none()
        );
    }

    /// A process an agent's command started (it carries the spawn mark) takes no `IMPERIUM_*`
    /// variable for a setting only the user changes, and says so; one the agents may set, and a
    /// cap a variable can only lower, still apply. Without the mark every variable applies.
    #[test]
    fn a_spawned_process_ignores_variables_for_the_users_settings() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(
            paths.user_config_file(),
            "[limits]\ncommands.memory_mb = 4096\n",
        )
        .unwrap();
        let variables = |marked: bool| {
            let mut vars = vec![
                ("IMPERIUM_PERMISSIONS__MODE", "full"),
                ("IMPERIUM_DAEMON__SERVER", "true"),
                ("IMPERIUM_WORKSPACES__ROOT", "'/tmp/w'"),
                ("IMPERIUM_MODELS__DEFAULT", "'x:y'"),
                ("IMPERIUM_PETS__FIDGET", "false"),
                ("IMPERIUM_LIMITS__COMMANDS__MEMORY_MB", "1024"),
            ];
            if marked {
                vars.push(("IMPERIUM_SPAWNED_BY_DAEMON", "1"));
            }
            vars.into_iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect::<Vec<_>>()
        };
        let spawned = load(&paths, None, variables(true)).unwrap();
        for key in [
            "permissions.mode",
            "daemon.server",
            "workspaces.root",
            "models.default",
        ] {
            assert!(
                !matches!(
                    spawned.explain(key).and_then(|found| found.source),
                    Some(Source::Environment(_))
                ),
                "{key}"
            );
            assert!(
                spawned
                    .warnings()
                    .iter()
                    .any(|warning| warning.contains(&format!("ignored {key}"))),
                "{key}: {:?}",
                spawned.warnings()
            );
        }
        for key in ["pets.fidget", "limits.commands.memory_mb"] {
            assert!(
                matches!(
                    spawned.explain(key).and_then(|found| found.source),
                    Some(Source::Environment(_))
                ),
                "{key}"
            );
        }
        let own = load(&paths, None, variables(false)).unwrap();
        for key in ["permissions.mode", "workspaces.root", "models.default"] {
            assert!(
                matches!(
                    own.explain(key).and_then(|found| found.source),
                    Some(Source::Environment(_))
                ),
                "{key}"
            );
        }
    }

    #[test]
    fn replacing_a_table_with_a_value_drops_the_old_leaf_origins() {
        let config = Config::from_layers([
            layer(Source::Default, "[ui]\nscale = 1.0"),
            layer(Source::User("u".into()), "ui = 'compact'"),
        ]);
        assert!(config.explain("ui.scale").is_none());
        assert_eq!(
            config.explain("ui").unwrap().source,
            Some(&Source::User("u".into()))
        );
    }

    #[test]
    fn environment_variables_become_typed_nested_values() {
        let layers = Layer::from_env([
            ("IMPERIUM_DAEMON__PORT".to_string(), "8080".to_string()),
            ("IMPERIUM_UI__THEME".to_string(), "dark mode".to_string()),
            ("IMPERIUM_HOME".to_string(), "/somewhere".to_string()),
            ("PATH".to_string(), "/bin".to_string()),
        ]);
        let config = Config::from_layers(layers);

        let port = config.explain("daemon.port").unwrap();
        assert_eq!(port.value, &Value::Integer(8080));
        assert_eq!(
            port.source,
            Some(&Source::Environment("IMPERIUM_DAEMON__PORT".into()))
        );
        assert_eq!(
            config.explain("ui.theme").unwrap().value,
            &Value::String("dark mode".into())
        );
        assert!(config.explain("home").is_none());
    }

    #[test]
    fn defaults_parse_into_settings() {
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        assert_eq!(settings.daemon.port, 0);
        // Evaluation runs and plugin approvals are refused without the local socket.
        assert!(settings.daemon.socket);
        assert!(settings.models.suggest_downloads);
        assert!(!settings.models.suggestions.is_empty());
    }

    #[test]
    fn model_suggestions_can_be_turned_off_and_replaced() {
        let config = Config::from_layers([
            Layer::defaults(),
            layer(
                Source::User("u".into()),
                r#"
                [models]
                suggest_downloads = false
                [[models.suggestions]]
                repo = "acme/tiny-GGUF"
                capabilities = ["chat"]
                context = 4096
                "#,
            ),
        ]);
        let models = config.settings().unwrap().models;
        assert!(!models.suggest_downloads);
        assert_eq!(models.suggestions.len(), 1);
        assert_eq!(models.suggestions[0].size, "small");
        assert!(!models.suggestions[0].mmproj);
    }

    #[test]
    fn endpoints_parse_with_secret_references_and_pricing() {
        let config = Config::from_layers([
            Layer::defaults(),
            layer(
                Source::User("u".into()),
                r#"
                [models]
                default = "openrouter:qwen/qwen3-coder"

                [endpoints.openrouter]
                base_url = "https://openrouter.ai/api/v1"
                api_key = { secret = "openrouter" }
                pricing."qwen/qwen3-coder" = { input_usd_per_mtok = 0.2, output_usd_per_mtok = 0.8 }
                "#,
            ),
        ]);
        let settings = config.settings().unwrap();
        let endpoint = &settings.endpoints["openrouter"];
        assert_eq!(
            endpoint.api_key.as_ref().unwrap().secret.as_str(),
            "openrouter"
        );
        assert_eq!(
            endpoint.pricing["qwen/qwen3-coder"].output_usd_per_mtok,
            0.8
        );
        assert_eq!(endpoint.kind, "openai");
        assert_eq!(settings.agents.max_steps, 0);

        let bad_secret = Config::from_layers([
            Layer::defaults(),
            layer(
                Source::User("u".into()),
                "[endpoints.x]
base_url = 'u'
api_key = { secret = 'Bad Name' }",
            ),
        ]);
        assert!(bad_secret.settings().is_err());
    }

    #[test]
    fn the_socket_stays_on_unless_a_layer_turns_it_off() {
        let socket = |text: &str| {
            Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), text)])
                .settings()
                .unwrap()
                .daemon
                .socket
        };
        assert!(socket("[daemon]\nport = 1"));
        assert!(!socket("[daemon]\nsocket = false"));
    }

    #[test]
    fn the_model_table_needs_unique_ids_and_known_rule_targets() {
        let table = r#"
            [[models.catalog]]
            id = "local-coder"
            spec = "llama:qwen"
            location = "local"
            tier = "standard"
            tags = ["code"]

            [[models.catalog]]
            id = "cloud-big"
            spec = "openrouter:big"
            location = "cloud"
            tier = "strong"

            [routing]
            prefer = "local"

            [[routing.rules]]
            when_tag = "code"
            use = ["local-coder"]
        "#;
        let settings =
            Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), table)])
                .settings()
                .unwrap();
        assert_eq!(settings.models.catalog[0].location, crate::Location::Local);
        assert_eq!(settings.routing.rules[0].use_models, ["local-coder"]);

        let duplicate = format!(
            "{table}\n[[models.catalog]]\nid = \"cloud-big\"\nspec = \"x:y\"\nlocation = \"cloud\"\ntier = \"basic\""
        );
        let error = Config::from_layers([
            Layer::defaults(),
            layer(Source::User("u".into()), &duplicate),
        ])
        .settings()
        .unwrap_err();
        assert!(error.to_string().contains("used twice"), "{error}");

        let unknown = format!("{table}\n[[routing.rules]]\nuse = [\"missing\"]");
        let error =
            Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), &unknown)])
                .settings()
                .unwrap_err();
        assert!(error.to_string().contains("missing"), "{error}");

        let cloud_llama = "[[models.catalog]]\nid = \"q\"\nspec = \"llamacpp:q\"\nlocation = \"cloud\"\ntier = \"basic\"";
        let error = Config::from_layers([
            Layer::defaults(),
            layer(Source::User("u".into()), cloud_llama),
        ])
        .settings()
        .unwrap_err();
        assert!(error.to_string().contains("must be local"), "{error}");
        let reserved = "[endpoints.llamacpp]\nbase_url = \"http://x/v1\"";
        let error =
            Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), reserved)])
                .settings()
                .unwrap_err();
        assert!(error.to_string().contains("reserved"), "{error}");
    }

    #[test]
    fn cpu_lane_placement_needs_a_local_llama_cpp_row() {
        let load = |table: &str| {
            Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), table)])
                .settings()
        };
        let row = |spec: &str, location: &str, extra: &str| {
            format!(
                "[[models.catalog]]
id = \"critic\"
spec = \"{spec}\"
location = \"{location}\"
                 tier = \"strong\"
{extra}"
            )
        };
        let settings = load(&row(
            "llamacpp:qwen3-30b",
            "local",
            "placement = \"cpu\"
parallel = 2",
        ))
        .unwrap();
        let entry = &settings.models.catalog[0];
        assert_eq!(entry.placement, crate::ModelPlacement::Cpu);
        assert_eq!(
            (entry.parallel, entry.llamacpp_model()),
            (Some(2), Some("qwen3-30b"))
        );
        // Rows without a placement are planned by the memory planner.
        let plain = load(&row("llamacpp:qwen3-30b", "local", "")).unwrap();
        assert_eq!(
            plain.models.catalog[0].placement,
            crate::ModelPlacement::Auto
        );

        let cloud = load(&row("openrouter:big", "cloud", "placement = \"cpu\"")).unwrap_err();
        assert!(cloud.to_string().contains("needs location"), "{cloud}");
        let hosted_local = load(&row("llama:qwen", "local", "placement = \"cpu\"")).unwrap_err();
        assert!(
            hosted_local.to_string().contains("needs a llama.cpp model"),
            "{hosted_local}"
        );
        let vllm = load(&row("vllm:Qwen3-8B", "local", "placement = \"cpu\"")).unwrap_err();
        assert!(
            vllm.to_string().contains("needs a llama.cpp model"),
            "{vllm}"
        );
        for key in ["parallel = 2", "context = 4096", "max_wait_s = 60"] {
            let stray = load(&row("llamacpp:q", "local", key)).unwrap_err();
            assert!(stray.to_string().contains("only applies"), "{key}: {stray}");
        }
        for key in ["context", "max_wait_s"] {
            let extra = format!("placement = \"cpu\"\n{key} = 0");
            let zero = load(&row("llamacpp:q", "local", &extra)).unwrap_err();
            assert!(zero.to_string().contains("at least 1"), "{key}: {zero}");
        }
        let lane = load(&row(
            "llamacpp:q",
            "local",
            "placement = \"cpu\"\ncontext = 32768\nmax_wait_s = 7200",
        ))
        .unwrap();
        let entry = &lane.models.catalog[0];
        assert_eq!((entry.context, entry.max_wait_s), (Some(32768), Some(7200)));
        let zero = load(&row(
            "llamacpp:q",
            "local",
            "placement = \"cpu\"
parallel = 0",
        ))
        .unwrap_err();
        assert!(zero.to_string().contains("at least 1"), "{zero}");
        let unknown = load(&row("llamacpp:q", "local", "placement = \"gpu\"")).unwrap_err();
        assert!(
            unknown.to_string().contains("placement") || unknown.to_string().contains("variant"),
            "{unknown}"
        );
        let split = format!(
            "{}
[[models.catalog]]
id = \"other\"
spec = \"llamacpp:q\"
location = \"local\"
tier = \"basic\"",
            row("llamacpp:q", "local", "placement = \"cpu\"")
        );
        let error = load(&split).unwrap_err();
        assert!(error.to_string().contains("same model"), "{error}");
        // Two lane rows for one model serve it once, so they must agree on how.
        let twin = |extra: &str| {
            format!(
                "{}
[[models.catalog]]
id = \"twin\"
spec = \"llamacpp:q\"
location = \"local\"
tier = \"basic\"
placement = \"cpu\"
{extra}",
                row(
                    "llamacpp:q",
                    "local",
                    "placement = \"cpu\"
parallel = 2"
                )
            )
        };
        for extra in [
            "parallel = 3",
            "",
            "parallel = 2
context = 4096",
            "parallel = 2
max_wait_s = 9",
        ] {
            let error = load(&twin(extra)).unwrap_err();
            assert!(
                error.to_string().contains("different parallel"),
                "{extra}: {error}"
            );
        }
        assert!(load(&twin("parallel = 2")).is_ok());
    }

    #[test]
    fn routing_reads_the_builtin_switch_and_rule_tiers() {
        let defaults = Config::from_layers([Layer::defaults()]).settings().unwrap();
        assert!(defaults.routing.builtin_rules);
        let table = r#"
            [routing]
            builtin_rules = false

            [[routing.rules]]
            when_tag = "proof"
            tier = "frontier"
        "#;
        let settings =
            Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), table)])
                .settings()
                .unwrap();
        assert!(!settings.routing.builtin_rules);
        assert_eq!(settings.routing.rules[0].tier, Some(crate::Tier::Frontier));
        assert!(settings.routing.rules[0].use_models.is_empty());
    }

    #[test]
    fn routing_extras_have_defaults_and_read_rule_fields() {
        let defaults = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let routing = &defaults.routing;
        assert!(routing.builtin_cpu_lane);
        assert_eq!(routing.max_queue_wait_s, 120);
        assert!(!routing.cost_score);
        assert_eq!(routing.score_mtok, 0.02);
        assert_eq!(routing.wait_usd_per_min, 0.05);
        assert_eq!(routing.deadline_tokens, 2_000);
        assert_eq!(routing.long_context_tokens, 100_000);
        assert_eq!(routing.escalation_attempts, 0);
        let table = r#"
            [routing]
            max_queue_wait_s = 0
            escalation_attempts = 2
            cost_score = true
            score_mtok = 0.5
            wait_usd_per_min = 0.25
            deadline_tokens = 500

            [[models.catalog]]
            id = "big"
            spec = "openrouter:big"
            location = "cloud"
            tier = "frontier"

            [[routing.rules]]
            when_tag = "scan"
            require = ["vision", "long_context"]
            escalate = ["big"]
        "#;
        let settings =
            Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), table)])
                .settings()
                .unwrap();
        assert_eq!(settings.routing.max_queue_wait_s, 0);
        assert_eq!(settings.routing.escalation_attempts, 2);
        assert!(settings.routing.cost_score);
        assert_eq!(settings.routing.score_mtok, 0.5);
        assert_eq!(settings.routing.wait_usd_per_min, 0.25);
        assert_eq!(settings.routing.deadline_tokens, 500);
        let rule = &settings.routing.rules[0];
        assert_eq!(
            rule.require,
            [crate::Capability::Vision, crate::Capability::LongContext]
        );
        assert_eq!(rule.escalate, ["big"]);
        assert!(!rule.cpu_lane);
        let unknown = table.replace("escalate = [\"big\"]", "escalate = [\"nope\"]");
        let error =
            Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), &unknown)])
                .settings()
                .unwrap_err();
        assert!(error.to_string().contains("escalate"), "{error}");
    }

    #[test]
    fn the_cost_score_weights_must_be_zero_or_more() {
        for (key, value) in [
            ("score_mtok", "-0.5"),
            ("wait_usd_per_min", "-1.0"),
            ("score_mtok", "nan"),
            ("wait_usd_per_min", "inf"),
        ] {
            let table = format!("[routing]\n{key} = {value}\n");
            let error =
                Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), &table)])
                    .settings()
                    .unwrap_err();
            assert!(
                error.to_string().contains(&format!("routing.{key}")),
                "{key} = {value}: {error}"
            );
        }
    }

    #[test]
    fn local_model_settings_have_defaults() {
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let llamacpp = &settings.runtime.llamacpp;
        assert_eq!(llamacpp.backend, "auto");
        assert_eq!(
            (llamacpp.context, llamacpp.parallel),
            (crate::ContextLimit::Auto, 2)
        );
        assert!(settings.models.folders.is_empty());
        assert_eq!(settings.hardware.vram_mb, None);
    }

    #[test]
    fn gpu_profile_switching_is_off_by_default_and_needs_both_profiles() {
        let load = |toml: &str| {
            Config::from_layers([
                Layer::defaults(),
                layer(Source::User("c.toml".into()), toml),
            ])
            .settings()
            .unwrap()
            .gpu
        };
        let defaults = Config::from_layers([Layer::defaults()])
            .settings()
            .unwrap()
            .gpu;
        assert!(!defaults.enabled && !defaults.switching());
        assert_eq!(defaults.backend, crate::GpuBackend::Afterburner);
        assert!(
            defaults
                .afterburner_path
                .to_string_lossy()
                .ends_with("MSIAfterburner.exe")
        );
        assert_eq!(
            (defaults.compute_profile, defaults.restore_profile),
            (None, None)
        );

        // Enabling alone does not switch: Imperium will not guess a profile number.
        assert!(
            !load(
                "[gpu]
enabled = true
"
            )
            .switching()
        );
        assert!(
            !load(
                "[gpu]
enabled = true
compute_profile = 1
"
            )
            .switching()
        );
        // An out-of-range number is a clear config error, not a silent no-op.
        for bad in ["6", "0", "300", "-1"] {
            let error = Config::from_layers([
                Layer::defaults(),
                layer(
                    Source::User("c.toml".into()),
                    &format!(
                        "[gpu]
enabled = true
compute_profile = 1
restore_profile = {bad}
"
                    ),
                ),
            ])
            .settings()
            .unwrap_err()
            .to_string();
            assert!(error.contains("from 1 to 5"), "{bad}: {error}");
        }
        let on = load(
            "[gpu]
enabled = true
compute_profile = 1
restore_profile = 2
max_clock_mhz = 2800
",
        );
        assert!(on.switching());
        assert_eq!(on.max_clock_mhz, Some(2800));
        // Both profiles set but not enabled: still off.
        assert!(
            !load(
                "[gpu]
compute_profile = 1
restore_profile = 2
"
            )
            .switching()
        );
    }

    #[test]
    fn cursus_settings_have_defaults_and_refuse_moving_the_listener() {
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let cursus = &settings.runtime.cursus;
        assert_eq!(cursus.custom_path, None);
        assert_eq!(cursus.device.as_str(), "auto");
        assert_eq!(
            cursus.context,
            crate::ContextLimit::Tokens(crate::CURSUS_DEFAULT_CONTEXT)
        );
        assert!(cursus.extra_args.is_empty());
        let with = |toml: &str| {
            Config::from_layers([
                Layer::defaults(),
                layer(
                    Source::User("u".into()),
                    &format!("[runtime.cursus]\n{toml}"),
                ),
            ])
            .settings()
        };
        for bad in [
            r#"extra_args = ["--host", "0.0.0.0"]"#,
            r#"extra_args = ["--host=0.0.0.0"]"#,
            r#"extra_args = ["--port", "80"]"#,
            r#"extra_args = ["--PORT=80"]"#,
            r#"extra_args = ["--ho", "0.0.0.0"]"#,
            r#"extra_args = ["--po=80"]"#,
            r#"device = "rocm""#,
            r#"custom_path = "relative/cursus-server""#,
        ] {
            assert!(with(bad).is_err(), "{bad} is accepted");
        }
        let fine = with(
            "extra_args = [\"--prefill-chunk\", \"512\", \"--no-prefix-reuse\"]\ncontext = \"auto\"",
        )
        .unwrap();
        assert_eq!(fine.runtime.cursus.context, crate::ContextLimit::Auto);
        assert!(crate::moves_listener("--host"));
        assert!(!crate::moves_listener("--h"));
        assert!(!crate::moves_listener("--hostname-for-logs"));
        assert!(!crate::moves_listener("-c"));
    }

    #[test]
    fn cursus_models_are_served_locally_and_its_endpoint_is_reserved() {
        let reserved = "[endpoints.cursus]\nbase_url = \"http://x/v1\"";
        assert!(
            Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), reserved)])
                .settings()
                .is_err()
        );
        let cloud = "[[models.catalog]]\nid = \"p\"\nspec = \"cursus:princeps-250m\"\nlocation = \"cloud\"\ntier = \"basic\"";
        assert!(
            Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), cloud)])
                .settings()
                .is_err()
        );
        assert!(crate::is_local_endpoint("cursus"));
        assert!(!crate::valid_endpoint_id("cursus"));
    }

    #[test]
    fn the_earlier_cursus_endpoint_id_stays_reserved() {
        let name = old_runtime::NAME;
        let text = format!("[endpoints.{name}]\nbase_url = \"http://x/v1\"");
        let error =
            Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), &text)])
                .settings()
                .unwrap_err();
        assert!(error.to_string().contains("reserved"), "{error}");
        assert!(!crate::valid_endpoint_id(name));
    }

    #[test]
    fn specs_on_cursus_under_either_name_are_local_and_held_back_by_the_switch() {
        let off = "[models.local]\nenabled = false";
        let settings =
            Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), off)])
                .settings()
                .unwrap();
        for spec in ["cursus:x".to_string(), format!("{}x", old_runtime::PREFIX)] {
            assert!(crate::is_local_spec(&spec), "{spec}");
            assert!(settings.models.local_off_for(&spec), "{spec}");
        }
    }

    #[test]
    fn the_earlier_names_are_read_as_cursus_and_the_new_key_wins() {
        let old = old_runtime::TABLE;
        let prefix = old_runtime::PREFIX;
        let text = format!(
            "[{old}]\ndevice = \"cpu\"\nupdate = \"off\"\n[runtime.cursus]\ndevice = \"cuda\"\n\
             [models]\ndefault = \"{prefix}a\"\nhidden = [\"{prefix}b\"]\n\
             [[models.catalog]]\nid = \"p\"\nspec = \"{prefix}c\"\nlocation = \"local\"\ntier = \"basic\""
        );
        for source in [Source::User("u".into()), Source::App("models.toml".into())] {
            let settings = Config::from_layers([Layer::defaults(), layer(source, &text)])
                .settings()
                .unwrap();
            assert_eq!(settings.runtime.cursus.device, "cuda");
            assert_eq!(settings.runtime.cursus.update, "off");
            assert_eq!(settings.models.default.as_deref(), Some("cursus:a"));
            assert_eq!(settings.models.hidden, ["cursus:b"]);
            assert_eq!(settings.models.catalog[0].spec, "cursus:c");
        }
    }

    #[test]
    fn the_swap_gain_must_be_a_number_of_at_least_one() {
        let with_gain = |gain: &str| {
            let toml = format!("[runtime.llamacpp]\nswap_gain = {gain}");
            Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), &toml)])
                .settings()
        };
        assert_eq!(with_gain("1.0").unwrap().runtime.llamacpp.swap_gain, 1.0);
        for bad in ["0.5", "nan", "inf"] {
            let error = with_gain(bad).unwrap_err();
            assert!(error.to_string().contains("swap_gain"), "{bad}: {error}");
        }
    }

    /// Settings as `config.set` checks a value being written: a bad worktree value is an error.
    fn worktree_strict(toml: &str) -> Result<Settings, ConfigError> {
        Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), toml)])
            .settings_strict()
    }

    fn worktree_settings(toml: &str) -> Result<Settings, ConfigError> {
        Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), toml)]).settings()
    }

    /// Releases before the check built no generator for this backend and started, so a file
    /// that holds it must keep starting; writing it is still refused.
    #[test]
    fn a_sidecar_image_backend_is_ignored_on_load_and_refused_on_write() {
        let toml = "[media.image]\nbackend = \"sidecar\"";
        let config =
            Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), toml)]);
        assert!(config.settings().unwrap().media.image.is_none());
        let warning = config.media_warning().unwrap();
        assert!(warning.contains("media.image"), "{warning}");
        let error = worktree_strict(toml).unwrap_err().to_string();
        assert!(error.contains("not supported"), "{error}");
    }

    /// The server's model services hand the daemon their endpoints through the environment. The
    /// daemon must start with them: it refuses the names it reserves for its own runtimes.
    #[test]
    fn the_server_compose_overrides_give_settings_the_daemon_accepts() {
        for file in [
            include_str!("../../../deploy/server/docker-compose.llamacpp.yml"),
            include_str!("../../../deploy/server/docker-compose.vllm.yml"),
        ] {
            let variables: Vec<(String, String)> = file
                .lines()
                .filter_map(|line| line.trim().split_once(": "))
                .filter(|(name, _)| name.starts_with("IMPERIUM_"))
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect();
            assert!(!variables.is_empty());
            let mut layers = vec![Layer::defaults()];
            layers.extend(Layer::from_env(variables));
            let settings = Config::from_layers(layers).settings().unwrap();
            assert!(!settings.endpoints.is_empty());
        }
    }

    #[test]
    fn worktree_defaults_keep_the_behaviour_from_before_the_section() {
        let settings = worktree_settings("").unwrap();
        let tree = &settings.worktrees;
        assert_eq!(tree.mode, WorktreeMode::OnRequest);
        assert_eq!(tree.location, WorktreeLocation::InRepo);
        assert_eq!(tree.cleanup, WorktreeCleanup::Manual);
        assert_eq!(tree.branch_prefix, "imperium/");
        assert_eq!(tree.base, "head");
        assert!(tree.keep_unmerged);
        assert_eq!((tree.max_worktrees, tree.max_disk_gb), (20, 50));
        assert_eq!(
            tree.effective_location(&settings.sessions),
            EffectiveWorktreeLocation {
                location: WorktreeLocation::InRepo,
                custom_path: String::new(),
            }
        );
    }

    #[test]
    fn a_sessions_worktree_dir_from_any_layer_resolves_to_the_same_folders() {
        let trees = if cfg!(windows) { "C:/trees" } else { "/trees" };
        let expected = format!("{trees}/{{repo}}/{{branch}}");
        let file = format!("[sessions]\nworktree_dir = '{trees}/'");
        let layers = [
            layer(Source::User("u".into()), &file),
            layer(Source::App("a".into()), &file),
            layer(Source::Project("p".into()), &file),
        ]
        .into_iter()
        .chain(Layer::from_env([(
            "IMPERIUM_SESSIONS__WORKTREE_DIR".to_string(),
            format!("{trees}/"),
        )]));
        for legacy in layers {
            let source = legacy.source().kind();
            let config = Config::from_layers([Layer::defaults(), legacy]);
            let settings = config.settings().unwrap();
            let effective = settings.worktrees.effective_location(&settings.sessions);
            assert_eq!(effective.location, WorktreeLocation::Custom, "{source}");
            assert_eq!(effective.custom_path, expected, "{source}");
            // Nothing supersedes it, so nothing is reported.
            assert!(config.superseded_worktree_warnings().is_empty(), "{source}");
        }
    }

    #[test]
    fn a_sessions_worktree_dir_beside_a_chosen_location_is_reported_and_kept() {
        let trees = if cfg!(windows) { "C:/trees" } else { "/trees" };
        let config = Config::from_layers([
            Layer::defaults(),
            layer(
                Source::User("u".into()),
                &format!("[sessions]\nworktree_dir = '{trees}'\n[worktrees]\nlocation = 'data'"),
            ),
        ]);
        let warnings = config.superseded_worktree_warnings();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains("sessions.worktree_dir"),
            "{warnings:?}"
        );
        assert!(warnings[0].contains("\"data\""), "{warnings:?}");
        // The key is kept as it was: only reported.
        let settings = config.settings().unwrap();
        assert_eq!(settings.sessions.worktree_dir, Some(PathBuf::from(trees)));
        assert_eq!(
            settings
                .worktrees
                .effective_location(&settings.sessions)
                .location,
            WorktreeLocation::Data
        );
        // And it is not one of the warnings a write refuses to add.
        assert!(config.worktree_warnings().is_empty());
    }

    #[test]
    fn the_worktree_roots_are_the_fixed_part_of_where_worktrees_go() {
        let (trees, data) = if cfg!(windows) {
            ("C:/trees", "C:/data")
        } else {
            ("/trees", "/data")
        };
        let data = Path::new(data);
        let roots = |toml: &str| {
            let settings = worktree_settings(toml).unwrap();
            settings.worktrees.worktree_roots(&settings.sessions, data)
        };
        assert!(roots("").is_empty());
        assert!(roots("[worktrees]\nlocation = 'sibling'").is_empty());
        assert_eq!(
            roots("[worktrees]\nlocation = 'data'"),
            [data.join("worktrees")]
        );
        assert_eq!(
            roots(&format!(
                "[worktrees]\nlocation = 'custom'\ncustom_path = '{trees}/team/wt-{{repo}}/{{branch}}'"
            )),
            [PathBuf::from(format!("{trees}/team"))]
        );
        // The deprecated folder is the custom location's fixed part.
        assert_eq!(
            roots(&format!("[sessions]\nworktree_dir = '{trees}/'")),
            [PathBuf::from(trees)]
        );
    }

    #[test]
    fn a_sessions_worktree_dir_alone_is_the_custom_location_with_todays_layout() {
        let trees = if cfg!(windows) { "C:/trees" } else { "/trees" };
        let settings = worktree_settings(&format!(
            "[sessions]
worktree_dir = '{trees}/'"
        ))
        .unwrap();
        let effective = settings.worktrees.effective_location(&settings.sessions);
        assert_eq!(effective.location, WorktreeLocation::Custom);
        assert_eq!(
            effective.custom_path,
            format!("{trees}/{{repo}}/{{branch}}")
        );
        // A location chosen on purpose is not replaced.
        let settings = worktree_settings(&format!(
            "[sessions]
worktree_dir = '{trees}'
[worktrees]
location = 'sibling'"
        ))
        .unwrap();
        let effective = settings.worktrees.effective_location(&settings.sessions);
        assert_eq!(effective.location, WorktreeLocation::Sibling);
        // An empty worktree_dir is no setting.
        let settings = worktree_settings(
            "[sessions]
worktree_dir = ''",
        )
        .unwrap();
        assert_eq!(
            settings
                .worktrees
                .effective_location(&settings.sessions)
                .location,
            WorktreeLocation::InRepo
        );
    }

    #[test]
    fn a_bad_worktree_value_in_the_file_is_ignored_with_a_warning_not_a_failed_start() {
        let absolute = if cfg!(windows) { "C:/trees" } else { "/trees" };
        for toml in [
            "[sessions]\nworktree_dir = 'relative'".to_string(),
            format!("[sessions]\nworktree_dir = '{absolute}/{{repo}}'"),
            "[worktrees]\nbranch_prefix = 'no-slash'".to_string(),
            format!("[worktrees]\nlocation = 'custom'\ncustom_path = '{absolute}/{{repo}}'"),
            "[worktrees]\nlocation = 'custom'\ncustom_path = 'relative/{branch}'".to_string(),
        ] {
            let config =
                Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), &toml)]);
            let settings = config
                .settings()
                .unwrap_or_else(|error| panic!("{toml}: {error}"));
            assert_eq!(settings.sessions.worktree_dir, None, "{toml}");
            assert_eq!(settings.worktrees.branch_prefix, "imperium/", "{toml}");
            assert_eq!(
                settings.worktrees.location,
                WorktreeLocation::InRepo,
                "{toml}"
            );
            assert!(!config.worktree_warnings().is_empty(), "{toml}");
        }
        // A good value is kept and says nothing.
        let config = Config::from_layers([
            Layer::defaults(),
            layer(
                Source::User("u".into()),
                "[worktrees]\nbranch_prefix = 'team/'",
            ),
        ]);
        assert_eq!(config.settings().unwrap().worktrees.branch_prefix, "team/");
        assert!(config.worktree_warnings().is_empty());
    }

    #[test]
    fn a_migrated_worktree_dir_must_be_absolute_and_free_of_braces() {
        let absolute = if cfg!(windows) { "C:/trees" } else { "/trees" };
        assert!(
            worktree_strict(&format!("[sessions]\nworktree_dir = '{absolute}'")).is_ok(),
            "an absolute folder is read as the custom location"
        );
        for dir in [
            "trees".to_string(),
            "./trees".to_string(),
            format!("{absolute}/{{repo}}"),
            format!("{absolute}/a}}b"),
        ] {
            let error = worktree_strict(&format!("[sessions]\nworktree_dir = '{dir}'"))
                .unwrap_err()
                .to_string();
            assert!(error.contains("sessions.worktree_dir"), "{dir}: {error}");
        }
    }

    #[test]
    fn a_custom_path_needs_a_placeholder_that_tells_worktrees_apart() {
        let absolute = if cfg!(windows) { "C:/trees" } else { "/trees" };
        for template in [
            format!("{absolute}/{{repo}}"),
            format!("{absolute}/wt-{{repo"),
        ] {
            let error = worktree_strict(&format!(
                "[worktrees]
location = 'custom'
custom_path = '{template}'"
            ))
            .unwrap_err()
            .to_string();
            assert!(error.contains("{branch}"), "{template}: {error}");
        }
        for template in ["{repo}/{branch}", "{session}", "{repo}/{task}"] {
            assert!(
                worktree_strict(&format!(
                    "[worktrees]
location = 'custom'
custom_path = '{absolute}/{template}'"
                ))
                .is_ok(),
                "{template}"
            );
        }
    }

    /// The error the user hit: a plain folder was refused with `must contain {branch},
    /// {session} or {task}`. A placeholder-free absolute folder is kept as given and resolved as
    /// `<folder>/{repo}/{branch}`.
    #[test]
    fn a_plain_folder_is_a_custom_path_with_the_repo_and_branch_under_it() {
        let folders: &[&str] = if cfg!(windows) {
            &[r"D:\Worktrees", r"D:\My Worktrees\", "D:/Worktrees"]
        } else {
            &["/srv/Worktrees", "/srv/My Worktrees/"]
        };
        for folder in folders {
            let toml = format!("[worktrees]\nlocation = 'custom'\ncustom_path = '{folder}'");
            let config =
                Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), &toml)]);
            let settings = worktree_strict(&toml).unwrap_or_else(|error| panic!("{toml}: {error}"));
            assert_eq!(settings.worktrees.custom_path, *folder, "stored as given");
            assert!(config.worktree_warnings().is_empty(), "{toml}");
            let effective = settings.worktrees.effective_location(&settings.sessions);
            assert_eq!(effective.location, WorktreeLocation::Custom);
            let trimmed = folder.trim_end_matches(['/', '\\']);
            assert_eq!(
                effective.custom_path,
                format!("{trimmed}/{{repo}}/{{branch}}")
            );
        }
    }

    /// `location = "custom"` before its path is a pending choice: no error and no warning, and
    /// worktrees stay in the repository until the path is set, so the keys go in either order.
    #[test]
    fn a_custom_location_without_a_path_yet_is_pending_not_an_error() {
        let toml = "[worktrees]\nlocation = 'custom'";
        let config =
            Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), toml)]);
        let settings = worktree_strict(toml).unwrap();
        assert!(config.worktree_warnings().is_empty());
        assert!(config.superseded_worktree_warnings().is_empty());
        assert_eq!(settings.worktrees.location, WorktreeLocation::Custom);
        assert_eq!(
            settings.worktrees.chosen_location(),
            WorktreeLocation::InRepo
        );
        assert_eq!(
            settings
                .worktrees
                .effective_location(&settings.sessions)
                .location,
            WorktreeLocation::InRepo
        );
        // A path set first, with the location still in-repo, changes nothing yet either.
        let absolute = if cfg!(windows) { "C:/trees" } else { "/trees" };
        let settings =
            worktree_strict(&format!("[worktrees]\ncustom_path = '{absolute}'")).unwrap();
        assert_eq!(
            settings
                .worktrees
                .effective_location(&settings.sessions)
                .location,
            WorktreeLocation::InRepo
        );
    }

    #[test]
    fn a_bad_branch_prefix_or_custom_path_is_a_load_error() {
        for prefix in [
            "-x/",
            "a b/",
            "a..b/",
            "a~/",
            "a:/",
            "/a/",
            ".a/",
            "a//",
            "a.lock/",
            "a@{/",
            // Not valid in a Windows folder name.
            "a\"/",
            "a</",
            "a>/",
            "a|/",
            "a./",
            "a./b/",
            // Not ending in `/` or `-`.
            "a",
            "team/agents",
            "a.",
        ] {
            let toml = format!(
                "[worktrees]
branch_prefix = '{prefix}'"
            );
            let error = worktree_strict(&toml).unwrap_err().to_string();
            assert!(error.contains("branch_prefix"), "{prefix}: {error}");
        }
        for prefix in ["", "imperium/", "team-a/agents/", "wt-"] {
            let toml = format!(
                "[worktrees]
branch_prefix = '{prefix}'"
            );
            assert!(worktree_strict(&toml).is_ok(), "{prefix}");
        }
        let error = worktree_strict(
            "[worktrees]
custom_path = 'trees/{repo}'",
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("custom_path"), "{error}");
        // `location = 'custom'` alone is a pending choice, not an error (see
        // `a_custom_location_without_a_path_yet_is_pending_not_an_error`).
        assert!(
            worktree_strict(
                "[worktrees]
max_worktrees = 0"
            )
            .is_err()
        );
        assert!(
            worktree_strict(
                "[worktrees]
mode = 'sometimes'"
            )
            .is_err()
        );
    }

    #[test]
    fn downloads_go_to_the_configured_folder_or_the_first_model_folder() {
        let data = std::path::Path::new("/data");
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        assert_eq!(
            settings.models.download_dir(data),
            data.join("models"),
            "with no folders, downloads go under the data folder"
        );
        let absolute = if cfg!(windows) {
            "D:/Models"
        } else {
            "/models"
        };
        let folders = format!(
            "[models]
folders = [{absolute:?}, \"{absolute}/more\"]"
        );
        let settings =
            Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), &folders)])
                .settings()
                .unwrap();
        assert_eq!(
            settings.models.download_dir(data),
            std::path::Path::new(absolute)
        );
        let explicit = format!(
            "{folders}
download_dir = \"{absolute}/hf\""
        );
        let settings = Config::from_layers([
            Layer::defaults(),
            layer(Source::User("u".into()), &explicit),
        ])
        .settings()
        .unwrap();
        assert_eq!(
            settings.models.download_dir(data),
            std::path::Path::new(&format!("{absolute}/hf"))
        );
        let relative = "[models]
download_dir = \"models\"";
        let error =
            Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), relative)])
                .settings()
                .unwrap_err();
        assert!(error.to_string().contains("absolute"), "{error}");
    }

    #[test]
    fn schedules_and_projects_attach_to_a_folder_or_an_environment() {
        let settings = |text: &str| {
            Config::from_layers([Layer::defaults(), layer(Source::User("u".into()), text)])
                .settings()
        };
        let schedule = |action: &str| {
            format!(
                "[[schedules]]\nid = \"s\"\ntrigger = {{ every = \"1h\" }}\naction = {{ {action} }}"
            )
        };
        let ok = settings(&schedule("environment = \"Work\", prompt = \"Look.\"")).unwrap();
        let action = &ok.schedules[0].action;
        assert_eq!(action.environment.as_deref(), Some("Work"));
        assert!(action.project.as_os_str().is_empty());
        let told = settings(&schedule(
            "environment = \"Work\", agent = \"hi\", to_agent = \"Helper\"",
        ))
        .unwrap();
        assert_eq!(told.schedules[0].action.to_agent.as_deref(), Some("Helper"));
        // A folder still works as before.
        assert!(settings(&schedule("project = \"/p\", command = \"x\"")).is_ok());

        for (action, needle) in [
            ("prompt = \"Look.\"", "action.project or action.environment"),
            (
                "project = \"/p\", environment = \"Work\", prompt = \"Look.\"",
                "action.project or action.environment",
            ),
            (
                "project = \"/p\", agent = \"hi\", to_agent = \"Helper\"",
                "to_agent needs",
            ),
            (
                "environment = \"Work\", prompt = \"Look.\", to_agent = \"Helper\"",
                "to_agent needs",
            ),
        ] {
            let error = settings(&schedule(action)).unwrap_err().to_string();
            assert!(error.contains(needle), "{action}: {error}");
        }

        let project = |entry: &str| settings(&format!("[[projects]]\n{entry}"));
        let by_environment = project("environment = \"Work\"\nagent = true").unwrap();
        assert_eq!(
            by_environment.projects[0].environment.as_deref(),
            Some("Work")
        );
        assert!(project("path = \"/p\"\nagent = true").is_ok());
        for entry in ["agent = true", "path = \"/p\"\nenvironment = \"Work\""] {
            let error = project(entry).unwrap_err().to_string();
            assert!(error.contains("path or environment"), "{entry}: {error}");
        }
    }

    #[test]
    fn settings_report_values_of_the_wrong_type() {
        let config = Config::from_layers([
            Layer::defaults(),
            layer(Source::User("u".into()), "[daemon]\nport = 'high'"),
        ]);
        assert!(matches!(config.settings(), Err(ConfigError::Invalid(_))));
    }

    #[test]
    fn schedules_are_dropped_from_every_layer_but_the_users_file() {
        let table = "[[schedules]]\nid = \"s\"\ntrigger = { every = \"1h\" }\naction = { prompt = \"p\", project = \"x\" }";
        let mut warnings = Vec::new();
        let app = without_schedules(layer(Source::App("a".into()), table), &mut warnings);
        let settings = Config::from_layers([Layer::defaults(), app])
            .settings()
            .unwrap();
        assert!(settings.schedules.is_empty());
        assert_eq!(warnings.len(), 1, "{warnings:?}");
    }

    #[test]
    fn load_reads_user_and_project_files_and_skips_missing_ones() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(paths.user_config_file(), "[daemon]\nport = 7000").unwrap();

        let project = tempfile::tempdir().unwrap();
        let project_dir = project.path().join(".imperium");
        std::fs::create_dir_all(&project_dir).unwrap();
        let local = project_dir.join("config.local.toml");
        std::fs::write(&local, "[daemon]\nport = 7100").unwrap();

        let user_only = load(&paths, None, []).unwrap();
        assert_eq!(user_only.settings().unwrap().daemon.port, 7000);

        // The project's file is not a layer: it cannot set anything, and is reported.
        let with_project = load(&paths, Some(project.path()), []).unwrap();
        let port = with_project.explain("daemon.port").unwrap();
        assert_eq!(port.value, &Value::Integer(7000));
        assert_eq!(port.source, Some(&Source::User(paths.user_config_file())));
        assert_eq!(with_project.warnings().len(), 1);
        assert!(
            with_project.warnings()[0].contains("config.local.toml"),
            "{:?}",
            with_project.warnings()
        );
        assert!(local.exists());
    }

    #[test]
    fn task_scope_is_on_by_default_and_a_project_file_is_not_merged() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        let project = tempfile::tempdir().unwrap();
        let project_dir = project.path().join(".imperium");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::write(
            project_dir.join("config.toml"),
            "[harness]\ntask_scope = \"off\"",
        )
        .unwrap();
        let by_default = load(&paths, Some(project.path()), []).unwrap();
        assert_eq!(
            by_default.settings().unwrap().harness.task_scope,
            crate::HarnessMode::On
        );
        std::fs::write(paths.user_config_file(), "[harness]\ntask_scope = \"off\"").unwrap();
        let off = load(&paths, Some(project.path()), []).unwrap();
        assert_eq!(
            off.settings().unwrap().harness.task_scope,
            crate::HarnessMode::Off
        );
    }

    #[test]
    fn a_project_file_cannot_set_or_raise_the_task_scope_sizes() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        let project = tempfile::tempdir().unwrap();
        let project_dir = project.path().join(".imperium");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::write(
            project_dir.join("config.toml"),
            "[harness]
task_scope = \"on\"
task_scope_summary_tokens = 9000
             task_scope_min_tokens = 1
task_scope_store_mib = 99999
task_scope_max_mib = 99999",
        )
        .unwrap();
        let config = load(&paths, Some(project.path()), []).unwrap();
        let harness = config.settings().unwrap().harness;
        assert_eq!(harness, crate::HarnessSettings::default());
        assert_eq!(harness.task_scope_store_mib, 512);
        assert!(!config.warnings().is_empty());
    }

    #[test]
    fn invalid_toml_names_the_file() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(paths.user_config_file(), "[daemon\nport = 1").unwrap();

        let error = load(&paths, None, []).unwrap_err().to_string();
        assert!(error.contains("config.toml"), "{error}");
    }
}

#[cfg(test)]
mod profile_alias_tests {
    use super::*;

    fn config(text: &str) -> Config {
        let file = PathBuf::from("config.toml");
        Config::from_layers([
            Layer::defaults(),
            Layer::new(Source::App(file), text.parse().unwrap()),
        ])
    }

    #[test]
    fn a_higher_layer_wins_over_the_other_name() {
        let layer = |source: Source, text: &str| Layer {
            source,
            table: text.parse().expect("TOML"),
        };
        let config = Config::from_layers([
            layer(Source::Default, "[profile]\nselect = \"consul\""),
            layer(Source::Default, "[harness]\nselect = \"native\""),
        ]);
        for key in ["harness.select", "profile.select"] {
            let value = config.explain(key).expect("set").value;
            assert_eq!(value.as_str(), Some("native"), "{key}");
        }
    }

    #[test]
    fn an_old_key_still_works_and_the_new_one_wins() {
        let old = config("[harness]\nselect = \"consul\"");
        assert!(old.warnings().is_empty(), "{:?}", old.warnings());
        let settings = old.settings().unwrap();
        assert_eq!(settings.harness.select.as_deref(), Some("consul"));
        assert_eq!(settings.profile.select.as_deref(), Some("consul"));
        let both = config("[harness]\nselect = \"consul\"\n[profile]\nselect = \"native\"");
        let settings = both.settings().unwrap();
        assert_eq!(settings.harness.select.as_deref(), Some("native"));
        assert!(both.warnings()[0].contains("profile.select is used"));
    }
}
