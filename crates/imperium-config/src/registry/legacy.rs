use imperium_policy::old_runtime;
use toml_edit::{InlineTable, Key, RawString, Table, Value};

use super::*;

/// The one-time migration of the local-models switch (`models.local.enabled`), run at the
/// daemon's first start of the version that introduced it. With the switch unset in every layer
/// and no `models.local.migrated`, it writes the switch to the user's file explicitly: true when
/// local models were set up before ([`crate::Settings::has_local_setup`], or a non-empty
/// download folder such as `<data>/models`), else false. It also sets `models.local.migrated`,
/// after which an unset switch means off and nothing is inferred. Returns the value written,
/// or `None` when it had already run or the switch was set explicitly (which only records the
/// marker).
pub fn migrate_local_switch(
    paths: &Paths,
    env: impl IntoIterator<Item = (String, String)>,
) -> Result<Option<bool>, SetError> {
    let env: Vec<(String, String)> = env.into_iter().collect();
    let config = load(paths, None, env.clone()).map_err(|error| SetError::UserFile {
        path: paths.user_config_file(),
        message: error.to_string(),
    })?;
    let done = config
        .explain("models.local.migrated")
        .is_some_and(|set| set.value.as_bool() == Some(true));
    if done {
        return Ok(None);
    }
    let explicit = config.explain("models.local.enabled").is_some();
    let mut written = None;
    if !explicit {
        // Unmigrated, so this infers from the settings.
        let settings = config.settings().map_err(|error| SetError::UserFile {
            path: paths.user_config_file(),
            message: error.to_string(),
        })?;
        let downloads = settings.models.download_dir(paths.data_dir());
        let downloaded =
            std::fs::read_dir(&downloads).is_ok_and(|mut found| found.next().is_some());
        written = Some(settings.models.local.enabled || downloaded);
    }
    edit_written_keys(
        paths,
        env,
        &["models.local.enabled", "models.local.migrated"],
        |document| {
            if let Some(on) = written {
                edit(document, "models.local.enabled", Some(on.into()))?;
            }
            edit(document, "models.local.migrated", Some(true.into()))
        },
    )?;
    Ok(written)
}

/// The one-time move of the settings written under the names Cursus had before
/// ([`imperium_policy::old_runtime`]), run at the daemon's start: in the user's `config.toml` the
/// table under `[runtime]` becomes `[runtime.cursus]`, and model specs under `models` and
/// `routing` take the `cursus:` prefix. Comments and other keys are kept, and a key set under both
/// names keeps the value of the new one. No marker is needed: with nothing old left, nothing is
/// written. Returns whether the file was rewritten.
///
/// A file that is read-only, is not TOML, or would not load afterwards is left as it was and is an
/// error; the config layers still read the old names.
pub fn migrate_runtime_name(
    paths: &Paths,
    env: impl IntoIterator<Item = (String, String)>,
) -> Result<bool, SetError> {
    let path = paths.user_config_file();
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(source) => return Err(SetError::Write { path, source }),
    };
    let mut probe: DocumentMut =
        text.parse()
            .map_err(|error: toml_edit::TomlError| SetError::UserFile {
                path: path.clone(),
                message: format!("it is not valid TOML: {error}"),
            })?;
    if !rename_runtime(&mut probe) {
        return Ok(false);
    }
    // The file is replaced through a temporary one, which Unix allows over a read-only file.
    if std::fs::metadata(&path).is_ok_and(|found| found.permissions().readonly()) {
        let source = std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "the file is read-only",
        );
        return Err(SetError::Write { path, source });
    }
    edit_written_keys(paths, env, &[], |document| {
        rename_runtime(document);
        Ok(())
    })?;
    Ok(true)
}

/// Rewrites the old names in `document`; false when it holds none.
fn rename_runtime(document: &mut DocumentMut) -> bool {
    let mut changed = match document.get_mut("runtime") {
        Some(Item::Table(runtime)) => rename_table(runtime),
        Some(Item::Value(Value::InlineTable(runtime))) => rename_inline_table(runtime),
        _ => false,
    };
    if let Some(overrides) = document
        .get_mut("models")
        .and_then(Item::as_table_like_mut)
        .and_then(|models| models.get_mut("overrides"))
        .and_then(Item::as_table_like_mut)
    {
        let old: Vec<(String, String)> = overrides
            .iter()
            .filter_map(|(id, _)| Some((id.to_string(), old_runtime::renamed_spec(id)?)))
            .collect();
        for (id, renamed) in old {
            if let Some(item) = overrides.remove(&id) {
                if !overrides.contains_key(&renamed) {
                    overrides.insert(&renamed, item);
                }
                changed = true;
            }
        }
    }
    for section in ["models", "routing"] {
        if let Some(item) = document.get_mut(section) {
            changed |= rename_item_specs(item);
        }
    }
    changed
}

/// The key the old one becomes, with the comments written on it.
fn new_key(old: &Key) -> Key {
    Key::new(old_runtime::NEW_NAME)
        .with_leaf_decor(old.leaf_decor().clone())
        .with_dotted_decor(old.dotted_decor().clone())
}

/// Moves the old table of `[runtime]` to the new name, or its keys into a table already there.
fn rename_table(runtime: &mut Table) -> bool {
    let Some((key, old)) = runtime.remove_entry(old_runtime::NAME) else {
        return false;
    };
    match runtime.get_mut(old_runtime::NEW_NAME) {
        None => {
            runtime.insert_formatted(&new_key(&key), old);
        }
        Some(new) => merge_into_new(new, old),
    }
    true
}

/// [`rename_table`] for `runtime = { ... }` written inline.
fn rename_inline_table(runtime: &mut InlineTable) -> bool {
    let Some((key, old)) = runtime.remove_entry(old_runtime::NAME) else {
        return false;
    };
    match runtime.get_mut(old_runtime::NEW_NAME) {
        None => {
            runtime.insert_formatted(&new_key(&key), old);
        }
        Some(Value::InlineTable(new)) => {
            if let Value::InlineTable(old) = old {
                for (key, value) in old.iter() {
                    if !new.contains_key(key) {
                        new.insert(key, value.clone());
                    }
                }
            }
        }
        Some(_) => {}
    }
    true
}

/// Adds to `new` the keys of `old` it does not set, with their comments and the comment above the
/// old table.
fn merge_into_new(new: &mut Item, old: Item) {
    let Ok(mut old) = old.into_table() else {
        return;
    };
    let above = old.decor().prefix().and_then(RawString::as_str);
    if let Item::Table(new) = new
        && let Some(above) = above.filter(|text| text.contains('#'))
    {
        let own = new.decor().prefix().and_then(RawString::as_str);
        let both = format!("{above}{}", own.unwrap_or_default());
        new.decor_mut().set_prefix(both);
    }
    let Some(new) = new.as_table_like_mut() else {
        return;
    };
    let keys: Vec<String> = old.iter().map(|(key, _)| key.to_string()).collect();
    for key in keys {
        if !new.contains_key(&key)
            && let Some((key, item)) = old.remove_entry(&key)
        {
            new.entry_format(&key).or_insert(item);
        }
    }
}

/// Rewrites every model spec under `item` that starts with the old prefix.
fn rename_item_specs(item: &mut Item) -> bool {
    match item {
        Item::Value(value) => rename_value_specs(value),
        Item::Table(table) => rename_table_specs(table),
        Item::ArrayOfTables(tables) => tables
            .iter_mut()
            .fold(false, |changed, table| rename_table_specs(table) | changed),
        Item::None => false,
    }
}

fn rename_table_specs(table: &mut Table) -> bool {
    table.iter_mut().fold(false, |changed, (_, item)| {
        rename_item_specs(item) | changed
    })
}

fn rename_value_specs(value: &mut Value) -> bool {
    match value {
        Value::String(spec) => {
            let Some(renamed) = old_runtime::renamed_spec(spec.value()) else {
                return false;
            };
            let decor = spec.decor().clone();
            *value = Value::from(renamed);
            *value.decor_mut() = decor;
            true
        }
        Value::Array(values) => values
            .iter_mut()
            .fold(false, |changed, value| rename_value_specs(value) | changed),
        Value::InlineTable(table) => table.iter_mut().fold(false, |changed, (_, value)| {
            rename_value_specs(value) | changed
        }),
        _ => false,
    }
}

/// The deprecated `sessions.worktree_dir` and what moving it to `[worktrees]` does
/// ([`move_legacy_worktree_dir`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyWorktreeDir {
    /// The folder as set; `None` when no layer sets it (then there is nothing to move).
    pub dir: Option<String>,
    /// The layer that sets it.
    pub source: Option<Source>,
    /// Whether it decides where worktrees go: it is valid and `worktrees.location` is left at
    /// `in-repo`. Otherwise a non-default location supersedes it, or it is ignored as invalid.
    pub in_effect: bool,
    /// The `worktrees.custom_path` it becomes (with `worktrees.location = "custom"`) when it is
    /// in effect: the same folders as today, `<dir>/{repo}/{branch}`.
    pub custom_path: Option<String>,
    /// Why it cannot be moved here; `None` when it can.
    pub refused: Option<String>,
    /// Whether the user file was rewritten.
    pub moved: bool,
}

/// Moves `sessions.worktree_dir` out of the user's `config.toml`: while it is in effect it is
/// written as `worktrees.location = "custom"` with `worktrees.custom_path = "<dir>/{repo}/{branch}"`
/// (so worktrees keep going to the same folders), and the old key is removed; when a set
/// `worktrees.location` supersedes it, or it is ignored as invalid, it is only removed. Only the
/// user file is written: a value from an environment variable or the app settings file is
/// refused (`refused` says where to change it), and so is a move whose `[worktrees]` keys another
/// layer would override. With `dry_run`, or nothing to move, nothing is written. Never run on
/// load: the user starts it.
pub fn move_legacy_worktree_dir(
    paths: &Paths,
    env: impl IntoIterator<Item = (String, String)>,
    dry_run: bool,
) -> Result<LegacyWorktreeDir, SetError> {
    const KEY: &str = "sessions.worktree_dir";
    let env: Vec<(String, String)> = env.into_iter().collect();
    let unreadable = |error: ConfigError| SetError::UserFile {
        path: paths.user_config_file(),
        message: error.to_string(),
    };
    let config = load(paths, None, env.clone()).map_err(unreadable)?;
    let set = config
        .explain(KEY)
        .and_then(|explained| Some((explained.value.as_str()?, explained.source.cloned())))
        .filter(|(dir, _)| !dir.is_empty())
        .map(|(dir, source)| (dir.to_string(), source));
    let Some((dir, source)) = set else {
        return Ok(LegacyWorktreeDir {
            dir: None,
            source: None,
            in_effect: false,
            custom_path: None,
            refused: None,
            moved: false,
        });
    };
    let settings = config.settings().map_err(unreadable)?;
    let effective = settings.worktrees.effective_location(&settings.sessions);
    let in_effect = settings.sessions.worktree_dir.is_some()
        && settings.worktrees.chosen_location() == crate::WorktreeLocation::InRepo;
    let custom_path = in_effect.then_some(effective.custom_path);
    let other_layer = |key: &str| {
        config
            .explain(key)
            .and_then(|explained| explained.source)
            .filter(|source| !matches!(source, Source::Default | Source::User(_)))
            .map(|source| {
                format!(
                    "{key} is set by the {source}, which Imperium does not rewrite; change or \
                     remove it there"
                )
            })
    };
    let refused = other_layer(KEY).or_else(|| {
        in_effect
            .then(|| {
                ["worktrees.location", "worktrees.custom_path"]
                    .into_iter()
                    .find_map(other_layer)
            })
            .flatten()
    });
    let mut result = LegacyWorktreeDir {
        dir: Some(dir),
        source,
        in_effect,
        custom_path,
        refused,
        moved: false,
    };
    if dry_run || result.refused.is_some() {
        return Ok(result);
    }
    let custom_path = result.custom_path.clone();
    edit_written_keys(
        paths,
        env,
        &[KEY, "worktrees.custom_path", "worktrees.location"],
        |document| {
            if let Some(template) = custom_path {
                edit(document, "worktrees.custom_path", Some(template.into()))?;
                edit(document, "worktrees.location", Some("custom".into()))?;
            }
            edit(document, KEY, None)
        },
    )?;
    result.moved = true;
    Ok(result)
}
