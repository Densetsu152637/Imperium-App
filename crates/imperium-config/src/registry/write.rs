use super::*;

/// Why a setting could not be changed.
#[derive(Debug, thiserror::Error)]
pub enum SetError {
    #[error("unknown setting {0:?}")]
    UnknownKey(String),
    #[error("{key}: {message}")]
    InvalidValue { key: String, message: String },
    #[error("cannot edit {}: {message}", path.display())]
    UserFile { path: PathBuf, message: String },
    #[error("could not write {}: {source}", path.display())]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
    /// The file was restored to what it was before.
    #[error("the change was not saved: {0}")]
    Rejected(ConfigError),
}

/// Serialises edits of the user file within this process.
static USER_FILE: Mutex<()> = Mutex::new(());

/// Writes `value` for `key` into the user's `config.toml` (creating it when missing), or
/// removes the key when `value` is null so a lower layer applies. Comments, formatting, and
/// keys this build does not know are kept. The whole configuration (user file and `env`, no
/// project) is then loaded and validated; if that fails the file is restored and the error
/// returned. Returns the setting's new state.
pub fn set_user_setting(
    paths: &Paths,
    key: &str,
    value: &Json,
    env: impl IntoIterator<Item = (String, String)>,
) -> Result<SettingState, SetError> {
    let mut states = set_user_settings(paths, &[(key, value.clone())], env)?;
    Ok(states.remove(0))
}

/// [`set_user_setting`] for several keys at once: all are written, or none (the file is
/// restored), and the checks that span keys see every new value together. For a method that
/// saves a group of settings (`api.set`); `config.set` writes one key.
pub fn set_user_settings(
    paths: &Paths,
    writes: &[(&str, Json)],
    env: impl IntoIterator<Item = (String, String)>,
) -> Result<Vec<SettingState>, SetError> {
    // Nothing to write: the file is not touched (or made).
    if writes.is_empty() {
        return Ok(Vec::new());
    }
    let mut edits = Vec::with_capacity(writes.len());
    for (key, value) in writes {
        let def = setting(key).ok_or_else(|| SetError::UnknownKey(key.to_string()))?;
        if crate::layers::ENVIRONMENT_ONLY_SETTINGS.contains(key) {
            return Err(SetError::InvalidValue {
                key: key.to_string(),
                message: format!(
                    "{key} is read only from the environment (IMPERIUM_{}), never from a file, so it cannot be set here",
                    key.to_ascii_uppercase().replace('.', "__")
                ),
            });
        }
        let new = match value {
            Json::Null => None,
            value => Some(
                to_toml(def, value).map_err(|message| SetError::InvalidValue {
                    key: key.to_string(),
                    message,
                })?,
            ),
        };
        edits.push((def, new));
    }
    let keys: Vec<&str> = writes.iter().map(|(key, _)| *key).collect();
    let config = edit_written_keys(paths, env, &keys, |document| {
        for (def, new) in &edits {
            // Either name of a renamed key writes the new one and removes the old.
            if let Some((old, renamed)) = renamed_profile_key(def.key) {
                edit(document, old, None)?;
                edit(document, renamed, new.clone())?;
            } else {
                edit(document, def.key, new.clone())?;
            }
        }
        Ok(())
    })?;
    let defaults = default_values();
    Ok(edits
        .iter()
        .map(|(def, _)| state(def, &config, &defaults))
        .collect())
}

/// Records the pins of an imported evaluation suite, `[eval.suites."<name>"]`, in the user's
/// configuration. Only the user's import calls it.
///
/// # Errors
///
/// When the configuration cannot be read or written.
pub fn set_eval_suite_pins(
    paths: &Paths,
    name: &str,
    pins: &crate::EvalSuitePins,
    env: impl IntoIterator<Item = (String, String)>,
) -> Result<(), SetError> {
    edit_written_keys(paths, env, &["eval.suites"], |document| {
        let mut entry = toml_edit::Table::new();
        entry["suite_sha256"] = toml_edit::value(pins.suite_sha256.as_str());
        entry["split_sha256"] = toml_edit::value(pins.split_sha256.as_str());
        entry["canary_sha256"] = toml_edit::value(pins.canary_sha256.as_str());
        let not_a_table = || "eval.suites is not a table".to_owned();
        let eval = document
            .entry("eval")
            .or_insert_with(toml_edit::table)
            .as_table_mut()
            .ok_or_else(not_a_table)?;
        eval.entry("suites")
            .or_insert_with(toml_edit::table)
            .as_table_mut()
            .ok_or_else(not_a_table)?
            .insert(name, toml_edit::Item::Table(entry));
        Ok(())
    })?;
    Ok(())
}

/// The old and new name of a `harness` key that `profile` renamed, given either.
fn renamed_profile_key(key: &str) -> Option<(&'static str, &'static str)> {
    [
        ("harness.select", "profile.select"),
        ("harness.offered", "profile.offered"),
    ]
    .into_iter()
    .find(|(old, new)| key == *old || key == *new)
}

/// The checks a setting gets when it is written, whichever method writes it (`config.set`,
/// `runtime.set_server`, `api.set`), beyond what loading validates: filesystem checks, which
/// must not fail a start when a file goes missing later, and checks of what a value lets in.
/// `written` are the keys being written; `settings` the configuration with them.
fn check_written(written: &[&str], settings: &crate::Settings) -> Result<(), String> {
    let api = &settings.api.openai_compatible;
    if written.iter().any(|key| {
        matches!(
            *key,
            "api.openai_compatible.bind" | "api.openai_compatible.allow_lan"
        )
    }) {
        crate::OpenAiApiSettings::listen_ip(&api.bind, api.allow_lan)?;
    }
    if written.contains(&"api.openai_compatible.expose") {
        crate::OpenAiApiSettings::check_expose(&api.expose, &settings.models)?;
    }
    if written.contains(&"runtime.llamacpp.custom_path")
        && let Some(path) = settings
            .runtime
            .llamacpp
            .custom_path
            .as_deref()
            .filter(|path| !path.as_os_str().is_empty())
    {
        crate::check_llama_server(path)?;
    }
    if written.contains(&"web.local.engines") {
        crate::check_local_search_engines(&settings.web.local.engines)?;
    }
    Ok(())
}

/// Applies `change` to the user's `config.toml` (creating it when missing) and saves it, keeping
/// comments, formatting, and keys this build does not know. The whole configuration (user file
/// and `env`, no project) is then loaded and validated; if that fails the file is restored and
/// the error returned. Returns the configuration as loaded after the change.
pub(crate) fn edit_user_file(
    paths: &Paths,
    env: impl IntoIterator<Item = (String, String)>,
    change: impl FnOnce(&mut DocumentMut) -> Result<(), String>,
) -> Result<Config, SetError> {
    edit_written_keys(paths, env, &[], change)
}

/// [`edit_user_file`] for a change that writes the registry keys `written`, which also get the
/// checks made only when a value is written ([`check_written`]).
pub(super) fn edit_written_keys(
    paths: &Paths,
    env: impl IntoIterator<Item = (String, String)>,
    written: &[&str],
    change: impl FnOnce(&mut DocumentMut) -> Result<(), String>,
) -> Result<Config, SetError> {
    let _guard = USER_FILE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let env: Vec<(String, String)> = env.into_iter().collect();
    // The worktree values already ignored: an edit is refused only for one it adds, so a value
    // that is bad already (in the file or the environment) never blocks another write, nor
    // the write that repairs it.
    let ignored_before = load(paths, None, env.clone())
        .map(|config| config.worktree_warnings())
        .unwrap_or_default();
    let path = paths.user_config_file();
    let previous = match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(source) => return Err(SetError::Write { path, source }),
    };
    let mut document: DocumentMut = previous.as_deref().unwrap_or_default().parse().map_err(
        |error: toml_edit::TomlError| SetError::UserFile {
            path: path.clone(),
            message: format!("it is not valid TOML: {error}"),
        },
    )?;
    change(&mut document).map_err(|message| SetError::UserFile {
        path: path.clone(),
        message,
    })?;
    write(&path, &document.to_string())?;
    let checked = load(paths, None, env).and_then(|config| {
        let settings = config.settings()?;
        check_written(written, &settings).map_err(ConfigError::Inconsistent)?;
        match config
            .worktree_warnings()
            .into_iter()
            .find(|warning| !ignored_before.contains(warning))
        {
            Some(warning) => Err(ConfigError::Inconsistent(warning)),
            None => Ok(config),
        }
    });
    match checked {
        Ok(config) => Ok(config),
        Err(error) => {
            let restored = match &previous {
                Some(text) => write(&path, text),
                None => std::fs::remove_file(&path).map_err(|source| SetError::Write {
                    path: path.clone(),
                    source,
                }),
            };
            restored?;
            Err(SetError::Rejected(error))
        }
    }
}

fn to_toml(def: &SettingDef, value: &Json) -> Result<toml_edit::Value, String> {
    let expected = |what: &str| format!("expected {what}, not {value}");
    let text = || value.as_str().ok_or_else(|| expected("a string"));
    let list = || -> Result<toml_edit::Value, String> {
        let items = value
            .as_array()
            .ok_or_else(|| expected("a list of strings"))?
            .iter()
            .map(|item| item.as_str().ok_or_else(|| expected("a list of strings")))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(toml_edit::Array::from_iter(items).into())
    };
    if def.key.starts_with("limits.")
        && (def.key.ends_with(".memory_mb")
            || def.key.ends_with(".processes")
            || def.key.ends_with(".reserve_mb"))
    {
        // `auto` or a whole number, written as the number.
        let cap = match value {
            Json::String(text) => crate::Cap::parse(text)?,
            _ => crate::Cap::Value(
                value
                    .as_u64()
                    .ok_or_else(|| expected("\"auto\" or a whole number"))?,
            ),
        };
        return Ok(match cap {
            crate::Cap::Auto => "auto".into(),
            crate::Cap::Value(value) => i64::try_from(value)
                .map_err(|_| expected("a smaller number"))?
                .into(),
        });
    }
    if def.key == "runtime.llamacpp.context"
        || def.key == "runtime.cursus.context"
        || def.key == "runtime.llamacpp.initial_pool"
    {
        // `auto` or a whole number, written as the number.
        let name = def.key.rsplit('.').next().unwrap_or(def.key);
        let limit = match value {
            Json::String(text) => crate::ContextLimit::parse_setting(text, name)?,
            _ => crate::ContextLimit::Tokens(
                value
                    .as_u64()
                    .and_then(|tokens| u32::try_from(tokens).ok())
                    .ok_or_else(|| expected("\"auto\" or a number of tokens"))?,
            ),
        };
        return Ok(match limit {
            crate::ContextLimit::Auto => "auto".into(),
            crate::ContextLimit::Tokens(tokens) => i64::from(tokens).into(),
        });
    }
    Ok(match def.kind {
        SettingKind::Bool => value
            .as_bool()
            .ok_or_else(|| expected("true or false"))?
            .into(),
        SettingKind::Integer => value
            .as_i64()
            .ok_or_else(|| expected("a whole number"))?
            .into(),
        SettingKind::Number => value.as_f64().ok_or_else(|| expected("a number"))?.into(),
        SettingKind::String | SettingKind::Path => text()?.into(),
        SettingKind::Enum => {
            let mut choice = text()?;
            // The older switch value, still accepted.
            if def.key == "memory.consolidate" && choice == "on" {
                choice = "weekly";
            }
            if !def.options.contains(&choice) {
                return Err(format!(
                    "{choice:?} is not one of {}",
                    def.options.join(", ")
                ));
            }
            choice.into()
        }
        SettingKind::PathList | SettingKind::StringList => list()?,
        SettingKind::SecretRef => {
            let name = text()?;
            let parsed = name
                .parse::<SecretName>()
                .map_err(|error| error.to_string())?;
            if let Some(why) = crate::foreign_reference(crate::SecretUser::Setting, &parsed) {
                return Err(why);
            }
            let mut table = toml_edit::InlineTable::new();
            table.insert("secret", name.into());
            toml_edit::Value::InlineTable(table)
        }
    })
}

/// Sets (or, with `None`, removes) a dotted key in `document`, creating tables as needed.
pub(super) fn edit(
    document: &mut DocumentMut,
    key: &str,
    new: Option<toml_edit::Value>,
) -> Result<(), String> {
    let parts: Vec<&str> = key.split('.').collect();
    let (leaf, parents) = parts.split_last().expect("keys are not empty");
    let mut table: &mut dyn TableLike = document.as_table_mut();
    for (depth, part) in parents.iter().enumerate() {
        if table.get(part).is_none() {
            if new.is_none() {
                return Ok(());
            }
            let mut child = toml_edit::Table::new();
            child.set_implicit(true);
            table.insert(part, Item::Table(child));
        }
        table = table
            .get_mut(part)
            .and_then(Item::as_table_like_mut)
            .ok_or_else(|| format!("{} is not a table", parts[..=depth].join(".")))?;
    }
    match new {
        Some(mut value) => match table.get_mut(leaf).and_then(Item::as_value_mut) {
            Some(existing) => {
                *value.decor_mut() = existing.decor().clone();
                *existing = value;
            }
            None => {
                table.insert(leaf, Item::Value(value));
            }
        },
        None => {
            table.remove(leaf);
        }
    }
    Ok(())
}

/// Replaces `path` through a temporary file beside it, so a reader never sees half a file.
fn write(path: &Path, text: &str) -> Result<(), SetError> {
    let failed = |source| SetError::Write {
        path: path.to_path_buf(),
        source,
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(failed)?;
    }
    let temporary = path.with_extension("toml.tmp");
    imperium_api::fs::replace_file(path, &temporary, text).map_err(failed)
}
