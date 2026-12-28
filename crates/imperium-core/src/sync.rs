//! `config.export`, `config.import` and the proposals an import leaves for the user.
//!
//! Only the units of [`SYNC_UNITS`] travel. A change that only narrows what agents may do, or a
//! personal preference, applies on import; anything else waits in `<data>/sync/proposals.json`
//! until the user accepts it. An imported file is untrusted: what it names beyond the allow-list
//! is dropped with a notice, and an export stops rather than carry a secret or a path of this
//! machine.

use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use imperium_config::{
    Config, SYNC_UNITS, Source, SyncClass, TeamChange, classify_entry, merged_entry,
    read_user_document, unit_entries, valid_endpoint_id, write_sync_entry,
};
use imperium_protocol::methods::{
    ConfigChange, ConfigImportResult, ConfigProposal, ProposalKind, ProposalState,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};

use crate::export::redaction::FinalScan;
use crate::state::DaemonState;
use crate::state::protect::SYNC_DIR;

/// The version of the settings file this build writes, and the newest it reads.
const FILE_FORMAT: i64 = 1;
const MAX_FILE_BYTES: usize = 1024 * 1024;
const STORE_VERSION: u32 = 1;
const SOURCE_IMPORT: &str = "import";
const OVERRIDDEN: &str = "overridden by app settings";

/// The desktop preferences that may travel (D-S10), besides every boolean `notify*` setting.
const DESKTOP_SETTINGS: &[&str] = &[
    "theme",
    "accent",
    "transparency",
    "uiScale",
    "proseScale",
    "codeScale",
    "maxProseCh",
    "density",
    "proseFont",
    "reduceMotion",
    "sendKey",
    "renderMarkdown",
    "wrapCode",
    "autoScroll",
    "pushToTalkKey",
    "shortcuts",
    "soundOnApproval",
    "soundOnFinish",
    "titleBadge",
];
const DESKTOP_LAYOUT: &[&str] = &[
    "sizes",
    "arrangement",
    "hidden",
    "introduced",
    "modules",
    "collapsed",
    "projectView",
    "sessionSort",
];

/// Serialises every read and write of the proposal store.
static STORE: Mutex<()> = Mutex::new(());

#[derive(Debug, Default, Serialize, Deserialize)]
struct Store {
    version: u32,
    next_id: u64,
    proposals: Vec<ConfigProposal>,
}

fn store_path(state: &DaemonState) -> PathBuf {
    state
        .paths()
        .data_dir()
        .join(SYNC_DIR)
        .join("proposals.json")
}

/// An unreadable or newer store is refused, never overwritten.
fn read_store(state: &DaemonState) -> Result<Store, String> {
    match std::fs::read_to_string(store_path(state)) {
        Ok(text) => {
            let store: Store = serde_json::from_str(&text)
                .map_err(|_| "the proposal store cannot be read".to_string())?;
            if store.version > STORE_VERSION {
                return Err("the proposal store is from a newer version".into());
            }
            Ok(store)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
        Err(error) => Err(format!("the proposal store cannot be read: {error}")),
    }
}

fn write_store(state: &DaemonState, store: &mut Store) -> Result<(), String> {
    store.version = STORE_VERSION;
    let path = store_path(state);
    let failed = |error: std::io::Error| format!("could not save the proposals: {error}");
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(failed)?;
    }
    let text = serde_json::to_string_pretty(store).map_err(|error| error.to_string())?;
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, text).map_err(failed)?;
    std::fs::rename(&temporary, &path).map_err(failed)
}

/// The user's and the app's settings files, without defaults, environment or projects.
fn own_layers(state: &DaemonState) -> Result<Config, String> {
    let layers = imperium_config::load_layers(state.paths(), None, std::iter::empty())
        .map_err(|error| error.to_string())?;
    Ok(Config::from_layers(layers.into_iter().filter(|layer| {
        matches!(layer.source(), Source::User(_) | Source::App(_))
    })))
}

/// The settings in force.
fn effective(state: &DaemonState) -> Result<Config, String> {
    imperium_config::load(state.paths(), None, std::env::vars()).map_err(|error| error.to_string())
}

/// The user file alone, which is what an undo restores.
fn user_document(state: &DaemonState) -> Result<Json, String> {
    let text = read_user_document(&state.paths().user_config_file())
        .map_err(|error| format!("could not read the user settings: {error}"))?;
    let table: toml::Table = text
        .parse()
        .map_err(|_| "the user settings file is not valid TOML".to_string())?;
    serde_json::to_value(table).map_err(|error| error.to_string())
}

fn lookup<'a>(document: &'a Json, key: &str) -> Option<&'a Json> {
    key.split('.')
        .try_fold(document, |value, part| value.get(part))
}

fn unit_value(config: &Config, unit: &str) -> Option<Json> {
    serde_json::to_value(config.explain(unit)?.value).ok()
}

fn entry_of(document: Option<&Json>, unit: &str, id: &str) -> Option<Json> {
    unit_entries(unit, document?)?
        .into_iter()
        .find(|(entry, _)| entry == id)
        .map(|(_, value)| value)
}

fn effective_entry(config: &Config, unit: &str, id: &str) -> Option<Json> {
    entry_of(unit_value(config, unit).as_ref(), unit, id)
}

/// Whether `text` names an absolute path of a machine. In `prose` a single `/word` is a command's
/// name, so a rooted token counts only with a second separator.
fn holds_absolute_path(text: &str, prose: bool) -> bool {
    text.split(|c: char| c.is_whitespace() || "\"'`()[]{}<>=,;|".contains(c))
        .any(|token| {
            let token = token.trim_start_matches('@');
            if token.starts_with("file:") {
                return true;
            }
            if token.contains("://") {
                return false;
            }
            let bytes = token.as_bytes();
            let drive = bytes.len() > 2
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && matches!(bytes[2], b'/' | b'\\');
            let rooted = token.starts_with('/')
                && token.trim_start_matches('/').len() > 1
                && token
                    .trim_start_matches('/')
                    .starts_with(|c: char| c.is_alphanumeric() || c == '.' || c == '_')
                && (!prose || token.trim_matches('/').contains('/'));
            drive
                || rooted
                || token.starts_with("~/")
                || token.starts_with("~\\")
                || token.starts_with("\\\\")
        })
}

/// Stops an export at the first key or string that holds a secret or a path, naming the key.
pub(crate) fn check_leaks(scan: &FinalScan, place: &str, value: &Json) -> Result<(), String> {
    let check = |text: &str| {
        if scan.text_holds_secret(text.as_bytes()) {
            Err(format!("export stopped: a secret is in {place}"))
        } else if holds_absolute_path(text, false) {
            Err(format!("export stopped: an absolute path is in {place}"))
        } else {
            Ok(())
        }
    };
    match value {
        Json::String(text) => check(text),
        Json::Array(items) => items
            .iter()
            .enumerate()
            .try_for_each(|(index, item)| check_leaks(scan, &format!("{place}[{index}]"), item)),
        Json::Object(map) => map.iter().try_for_each(|(key, item)| {
            check(key)?;
            let place = if place.is_empty() {
                key.clone()
            } else {
                format!("{place}.{key}")
            };
            check_leaks(scan, &place, item)
        }),
        _ => Ok(()),
    }
}

/// Stops a push whose free-text message holds a secret or a path.
pub(crate) fn check_message(scan: &FinalScan, message: &str) -> Result<(), String> {
    if scan.text_holds_secret(message.as_bytes()) {
        Err("push stopped: a secret is in the message".into())
    } else if holds_absolute_path(message, true) {
        Err("push stopped: an absolute path is in the message".into())
    } else {
        Ok(())
    }
}

/// `value` without nulls, which TOML cannot hold.
pub(crate) fn without_nulls(value: Json) -> Json {
    match value {
        Json::Object(map) => Json::Object(
            map.into_iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(key, value)| (key, without_nulls(value)))
                .collect(),
        ),
        Json::Array(items) => Json::Array(
            items
                .into_iter()
                .filter(|value| !value.is_null())
                .map(without_nulls)
                .collect(),
        ),
        other => other,
    }
}

/// The `[desktop]` section cut to the fields that may travel; the rest is named in `notices`.
fn desktop_section(given: &Json, notices: &mut Vec<String>) -> Option<Json> {
    let mut kept = Map::new();
    for (part, value) in given.as_object()? {
        let allowed = match part.as_str() {
            "settings" => DESKTOP_SETTINGS,
            "layout" => DESKTOP_LAYOUT,
            _ => {
                notices.push(format!("dropped desktop.{part}: it does not travel"));
                continue;
            }
        };
        let mut fields = Map::new();
        for (key, field) in value.as_object().into_iter().flatten() {
            let notify = part == "settings" && key.starts_with("notify") && field.is_boolean();
            if notify || allowed.contains(&key.as_str()) {
                fields.insert(key.clone(), without_nulls(field.clone()));
            } else {
                notices.push(format!("dropped desktop.{part}.{key}: it does not travel"));
            }
        }
        if !fields.is_empty() {
            kept.insert(part.clone(), Json::Object(fields));
        }
    }
    (!kept.is_empty()).then_some(Json::Object(kept))
}

fn insert(document: &mut Map<String, Json>, key: &str, value: Json) {
    match key.split_once('.') {
        None => {
            document.insert(key.to_string(), value);
        }
        Some((head, rest)) => {
            let table = document
                .entry(head)
                .or_insert_with(|| Json::Object(Map::new()));
            if let Some(table) = table.as_object_mut() {
                insert(table, rest, value);
            }
        }
    }
}

/// The settings file text: the syncable units of the user's own settings, and `desktop`.
pub(crate) fn export(state: &DaemonState, desktop: Option<&Json>) -> Result<String, String> {
    let config = own_layers(state)?;
    let mut document = Map::new();
    for unit in SYNC_UNITS {
        if let Some(value) = unit_value(&config, unit.key) {
            insert(&mut document, unit.key, without_nulls(value));
        }
    }
    if let Some(desktop) = desktop.and_then(|given| desktop_section(given, &mut Vec::new())) {
        document.insert("desktop".into(), desktop);
    }
    let scan = FinalScan::without_session(state)
        .map_err(|_| "export stopped: the stored secrets cannot be read".to_string())?;
    let document = Json::Object(document);
    check_leaks(&scan, "", &document)?;
    let mut table = toml::Table::try_from(&document).map_err(|error| error.to_string())?;
    table.insert("format".into(), toml::Value::Integer(FILE_FORMAT));
    table.insert(
        "app_version".into(),
        toml::Value::String(env!("CARGO_PKG_VERSION").into()),
    );
    let text = toml::to_string(&table).map_err(|error| error.to_string())?;
    if scan.text_holds_secret(text.as_bytes()) {
        return Err("export stopped: the file would hold a secret".into());
    }
    Ok(text)
}

/// Names every key of the file that no unit covers.
fn unknown_keys(prefix: &str, table: &Map<String, Json>, notices: &mut Vec<String>) {
    for (key, value) in table {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        if SYNC_UNITS.iter().any(|unit| unit.key == path)
            || (prefix.is_empty() && matches!(key.as_str(), "format" | "app_version" | "desktop"))
        {
            continue;
        }
        let parent = format!("{path}.");
        match value.as_object() {
            Some(inner) if SYNC_UNITS.iter().any(|unit| unit.key.starts_with(&parent)) => {
                unknown_keys(&path, inner, notices);
            }
            _ => notices.push(format!("ignored {path}: it is not a setting that travels")),
        }
    }
}

/// Reloads what an import, accept or undo may have changed, so it applies without a restart.
pub(crate) fn reload(state: &DaemonState) -> Result<(), String> {
    let config = effective(state)?;
    let fresh = config.settings().map_err(|error| error.to_string())?;
    let _saving = state
        .config_saves
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    state.remember_config(&config);
    let mut next = (*state.settings()).clone();
    next.models.catalog = fresh.models.catalog;
    next.endpoints = fresh.endpoints;
    next.budgets = fresh.budgets;
    next.permissions = fresh.permissions;
    next.pets = fresh.pets;
    next.policy.personality = fresh.policy.personality;
    // `replace_settings` adds the team layer, so the live copies below are taken from its result:
    // the files alone would forget the team's budgets and the alerts already sent for them.
    state.replace_settings(next);
    // Running sessions judge rules and budgets from their own live copies, which are only ever
    // set with the team layer: the budget book and the older rules and grants keep their own.
    let settings = state.settings();
    state.budgets().set_settings(settings.budgets.clone());
    state.permissions().set_global(&settings.permissions);
    Ok(())
}

/// Writes one entry into the user file and records it for undo. Returns a note when an app
/// setting keeps the value from taking effect.
fn apply(
    state: &DaemonState,
    unit: &str,
    id: &str,
    after: &Json,
    proposal: Option<&str>,
) -> Result<Option<String>, String> {
    let before = entry_of(lookup(&user_document(state)?, unit), unit, id);
    write_sync_entry(state.paths(), unit, id, Some(after), std::env::vars())
        .map_err(|error| error.to_string())?;
    crate::config_changes::record_setting(state, unit, id, before, Some(after), proposal, false);
    let now = effective_entry(&effective(state)?, unit, id);
    Ok((now.as_ref() != Some(after)).then(|| OVERRIDDEN.to_string()))
}

struct Change {
    unit: &'static str,
    id: String,
    before: Option<Json>,
    after: Json,
    class: SyncClass,
}

/// Imports a settings file's text. Nothing is written unless the whole file is valid. With
/// `dry_run` nothing is written at all. The second value is the `[desktop]` section for the
/// desktop app to apply.
pub(crate) fn import(
    state: &DaemonState,
    text: &str,
    dry_run: bool,
) -> Result<(ConfigImportResult, Option<Json>), String> {
    if text.len() > MAX_FILE_BYTES {
        return Err("the file is over 1 MiB".into());
    }
    let table: toml::Table = text
        .parse()
        .map_err(|_| "the file is not valid TOML".to_string())?;
    match table.get("format").and_then(toml::Value::as_integer) {
        Some(1..=FILE_FORMAT) => {}
        Some(_) => return Err("the file is from a newer version of Imperium".into()),
        None => return Err("the file has no format version".into()),
    }
    let document =
        serde_json::to_value(table).map_err(|_| "the file cannot be read".to_string())?;
    let mut notices = Vec::new();
    if let Some(map) = document.as_object() {
        unknown_keys("", map, &mut notices);
    }
    let desktop = document
        .get("desktop")
        .and_then(|given| desktop_section(given, &mut notices));

    let current = effective(state)?;
    let mut changes = Vec::new();
    for unit in SYNC_UNITS.iter().map(|unit| unit.key) {
        let Some(value) = lookup(&document, unit) else {
            continue;
        };
        let incoming =
            unit_entries(unit, value).ok_or_else(|| format!("{unit} is not in the right shape"))?;
        for (id, value) in incoming {
            if unit == "endpoints" && !valid_endpoint_id(&id) {
                return Err("an endpoint has a name that is not valid".into());
            }
            let before = effective_entry(&current, unit, &id);
            let after = merged_entry(unit, before.as_ref(), value);
            if before.as_ref() == Some(&after) {
                continue;
            }
            let class = classify_entry(unit, before.as_ref(), &after)?;
            changes.push(Change {
                unit,
                id,
                before,
                after,
                class,
            });
        }
    }

    let _store = STORE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut store = read_store(state)?;
    let user_file = state.paths().user_config_file();
    let original = read_user_document(&user_file).map_err(|error| error.to_string())?;
    let existed = user_file.exists();
    let mut proposals = Vec::new();
    for change in changes {
        match change.class {
            SyncClass::Never => {}
            SyncClass::Narrow if dry_run => {
                notices.push(format!("applies now: {} {}", change.unit, change.id));
            }
            SyncClass::Narrow => match apply(state, change.unit, &change.id, &change.after, None) {
                Ok(note) => {
                    if let Some(note) = note {
                        notices.push(format!("{} {}: {note}", change.unit, change.id));
                    }
                }
                Err(error) => {
                    // All or nothing: put the user file back.
                    let restored = if existed {
                        std::fs::write(&user_file, &original)
                    } else {
                        std::fs::remove_file(&user_file)
                    };
                    if restored.is_err() {
                        tracing::warn!("could not restore the user settings after an import");
                    }
                    return Err(error);
                }
            },
            SyncClass::Review => {
                store.next_id += 1;
                proposals.push(ConfigProposal {
                    id: format!("p{}", store.next_id),
                    kind: ProposalKind::Setting,
                    source: SOURCE_IMPORT.into(),
                    unit: change.unit.into(),
                    entry_id: change.id,
                    before: change.before,
                    after: Some(change.after),
                    state: ProposalState::Pending,
                    note: None,
                });
            }
        }
    }
    if !dry_run {
        // A newer proposal for the same entry from the same source replaces the waiting one.
        store.proposals.retain(|old| {
            old.state != ProposalState::Pending
                || !proposals.iter().any(|new| {
                    (&new.source, &new.unit, &new.entry_id)
                        == (&old.source, &old.unit, &old.entry_id)
                })
        });
        store.proposals.extend(proposals.iter().cloned());
        write_store(state, &mut store)?;
        reload(state)?;
    }
    Ok((ConfigImportResult { proposals, notices }, desktop))
}

pub(crate) fn proposals(state: &DaemonState) -> Result<Vec<ConfigProposal>, String> {
    let _store = STORE.lock().unwrap_or_else(PoisonError::into_inner);
    Ok(read_store(state)?.proposals)
}

fn pending<'a>(store: &'a mut Store, id: &str) -> Result<&'a mut ConfigProposal, String> {
    store
        .proposals
        .iter_mut()
        .find(|proposal| proposal.id == id && proposal.state == ProposalState::Pending)
        .ok_or_else(|| format!("no waiting proposal {id}"))
}

/// Replaces the waiting team proposals with `changes` from `source`. A value the user declined
/// is not proposed again.
pub(crate) fn record_team(
    state: &DaemonState,
    source: &str,
    changes: Vec<TeamChange>,
) -> Result<(), String> {
    let _store = STORE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut store = read_store(state)?;
    store
        .proposals
        .retain(|old| old.state != ProposalState::Pending || !old.source.starts_with("team:"));
    for change in changes {
        let declined = store.proposals.iter().any(|old| {
            old.state == ProposalState::Declined
                && old.source.starts_with("team:")
                && old.unit == change.unit
                && old.entry_id == change.id
                && old.after.as_ref() == Some(&change.after)
        });
        if declined {
            continue;
        }
        store.next_id += 1;
        store.proposals.push(ConfigProposal {
            id: format!("p{}", store.next_id),
            kind: ProposalKind::Setting,
            source: source.into(),
            unit: change.unit.into(),
            entry_id: change.id,
            before: change.before,
            after: Some(change.after),
            state: ProposalState::Pending,
            note: None,
        });
    }
    write_store(state, &mut store)
}

/// Adds a team proposal for an extension or a template, unless the user declined this very
/// value. An extension already accepted is not proposed again.
pub(crate) fn propose_team(
    state: &DaemonState,
    source: &str,
    kind: ProposalKind,
    (unit, entry_id): (&str, &str),
    before: Option<Json>,
    after: Json,
    note: Option<String>,
) -> Result<(), String> {
    let _store = STORE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut store = read_store(state)?;
    let decided = store.proposals.iter().any(|old| {
        old.source.starts_with("team:")
            && old.unit == unit
            && old.entry_id == entry_id
            && old.after.as_ref() == Some(&after)
            && (old.state == ProposalState::Declined
                || (old.state == ProposalState::Accepted && kind == ProposalKind::Extension))
    });
    if decided {
        return Ok(());
    }
    store.next_id += 1;
    store.proposals.push(ConfigProposal {
        id: format!("p{}", store.next_id),
        kind,
        source: source.into(),
        unit: unit.into(),
        entry_id: entry_id.into(),
        before,
        after: Some(after),
        state: ProposalState::Pending,
        note,
    });
    write_store(state, &mut store)
}

/// The waiting team proposal `id` that is not a setting.
pub(crate) fn pending_team(state: &DaemonState, id: &str) -> Result<ConfigProposal, String> {
    let _store = STORE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut store = read_store(state)?;
    let proposal = pending(&mut store, id)?;
    if proposal.kind == ProposalKind::Setting {
        return Err(format!("proposal {id} is a setting"));
    }
    Ok(proposal.clone())
}

pub(crate) fn settle_accepted(state: &DaemonState, id: &str) -> Result<(), String> {
    let _store = STORE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut store = read_store(state)?;
    pending(&mut store, id)?.state = ProposalState::Accepted;
    write_store(state, &mut store)
}

pub(crate) fn accept(state: &DaemonState, id: &str) -> Result<(), String> {
    let _store = STORE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut store = read_store(state)?;
    let proposal = pending(&mut store, id)?;
    // A team's proposal is recorded in the team layer, never written into the user file.
    if proposal.kind == ProposalKind::Setting && proposal.source.starts_with("team:") {
        let after = proposal
            .after
            .clone()
            .ok_or_else(|| format!("proposal {id} holds no value"))?;
        crate::team::accept(
            state,
            &proposal.source,
            &proposal.unit,
            &proposal.entry_id,
            &after,
        )?;
        proposal.state = ProposalState::Accepted;
        write_store(state, &mut store)?;
        return crate::team::apply_live(state);
    }
    if proposal.kind != ProposalKind::Setting || proposal.source != SOURCE_IMPORT {
        return Err(format!("proposal {id} cannot be accepted here"));
    }
    if !SYNC_UNITS.iter().any(|unit| unit.key == proposal.unit) {
        return Err(format!(
            "proposal {id} names a setting that does not travel"
        ));
    }
    let current = effective_entry(&effective(state)?, &proposal.unit, &proposal.entry_id);
    if current != proposal.before {
        return Err(format!(
            "the value changed since proposal {id} was made; import the file again"
        ));
    }
    let after = proposal
        .after
        .clone()
        .ok_or_else(|| format!("proposal {id} holds no value"))?;
    proposal.note = apply(state, &proposal.unit, &proposal.entry_id, &after, Some(id))?;
    proposal.state = ProposalState::Accepted;
    write_store(state, &mut store)?;
    reload(state)
}

pub(crate) fn decline(state: &DaemonState, id: &str) -> Result<(), String> {
    let _store = STORE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut store = read_store(state)?;
    let proposal = pending(&mut store, id)?;
    proposal.state = ProposalState::Declined;
    crate::config_changes::record_setting(
        state,
        &proposal.unit,
        &proposal.entry_id,
        None,
        None,
        Some(id),
        true,
    );
    write_store(state, &mut store)
}

/// Undoes a `setting` change: the user file gets its earlier entry back, and the proposal it came
/// from waits again.
pub(crate) fn undo(state: &DaemonState, change: &ConfigChange) -> Result<String, String> {
    let unit = change
        .name
        .as_deref()
        .ok_or("the change names no setting")?;
    let id = change.model.as_deref().unwrap_or_default();
    let declined = change.extension_kind.is_some();
    let _store = STORE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut store = read_store(state)?;
    if !declined {
        let read = |text: &Option<String>| {
            text.as_deref()
                .map(serde_json::from_str::<Json>)
                .transpose()
                .map_err(|_| "the recorded value cannot be read".to_string())
        };
        let (before, after) = (read(&change.before)?, read(&change.after)?);
        if entry_of(lookup(&user_document(state)?, unit), unit, id) != after {
            return Err(format!("{unit} changed since; it was left as it is"));
        }
        write_sync_entry(state.paths(), unit, id, before.as_ref(), std::env::vars())
            .map_err(|error| error.to_string())?;
    }
    if let Some(proposal) = store
        .proposals
        .iter_mut()
        .find(|proposal| Some(&proposal.id) == change.model_kind.as_ref())
    {
        proposal.state = ProposalState::Pending;
        proposal.note = None;
        write_store(state, &mut store)?;
    }
    reload(state)?;
    Ok(if declined {
        "The proposal is waiting again.".to_string()
    } else {
        format!("{unit} is back to what it was.")
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use imperium_config::{MemorySecrets, Paths, SecretStore as _};
    use serde_json::json;

    use super::*;

    const SECRET: &str = "heronmarshlagoon-4417";

    fn daemon(home: &std::path::Path, user: &str) -> Arc<DaemonState> {
        let paths = Paths::under(home);
        let file = paths.user_config_file();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, user).unwrap();
        let settings = imperium_config::load(&paths, None, std::iter::empty())
            .unwrap()
            .settings()
            .unwrap();
        let secrets = MemorySecrets::new();
        secrets
            .store(&"openrouter-api-key".parse().unwrap(), SECRET)
            .unwrap();
        DaemonState::with_secrets(paths, settings, None, Arc::new(secrets))
    }

    const USER: &str = r#"
[pets]
enabled = false

[permissions]
deny = ["Bash(curl *)"]
allow = ["Bash(cargo test *)"]

[endpoints.open]
base_url = "https://example.test/v1"
api_key = { secret = "openrouter-api-key" }
"#;

    #[test]
    fn a_clean_profile_gets_the_narrow_keys_and_proposals_for_the_rest() {
        let from = tempfile::tempdir().unwrap();
        let text = export(&daemon(from.path(), USER), None).unwrap();
        // L30: a secret travels by name only.
        assert!(
            text.contains("openrouter-api-key") && !text.contains(SECRET),
            "{text}"
        );
        assert!(
            !text.contains(&from.path().to_string_lossy().to_string()),
            "{text}"
        );

        let to = tempfile::tempdir().unwrap();
        let state = daemon(to.path(), "");
        let (result, _) = import(&state, &text, false).unwrap();
        let now = user_document(&state).unwrap();
        assert_eq!(lookup(&now, "pets.enabled"), Some(&json!(false)));
        assert_eq!(
            lookup(&now, "permissions.deny"),
            Some(&json!(["Bash(curl *)"]))
        );
        assert_eq!(lookup(&now, "permissions.allow"), None);
        assert_eq!(lookup(&now, "endpoints"), None);
        let units: Vec<&str> = result.proposals.iter().map(|p| p.unit.as_str()).collect();
        assert!(
            units.contains(&"endpoints") && units.contains(&"permissions.allow"),
            "{units:?}"
        );
    }

    #[test]
    fn a_known_value_or_a_path_stops_the_export_and_names_the_key() {
        let home = tempfile::tempdir().unwrap();
        // The configuration names the secret: a store that cannot list itself, as an OS keychain,
        // is searched for the names it is told of.
        let state = daemon(home.path(), USER);
        // L31 and L32.
        for (value, why) in [
            (SECRET, "a secret"),
            ("/home/someone/x", "an absolute path"),
        ] {
            let desktop = json!({"settings": {"accent": value}});
            let error = export(&state, Some(&desktop)).unwrap_err();
            assert!(
                error.contains(why) && error.contains("desktop.settings.accent"),
                "{error}"
            );
            assert!(!error.contains(value), "{error}");
        }
        // L33: a model card's text.
        let card = format!(
            "{USER}\n[[models.catalog]]\nid = \"m\"\nspec = \"open:m\"\nlocation = \"cloud\"\ntier = \"basic\"\ncard = \"key {SECRET}\"\n"
        );
        let other = tempfile::tempdir().unwrap();
        let error = export(&daemon(other.path(), &card), None).unwrap_err();
        assert!(
            error.contains("models.catalog[0].card") && !error.contains(SECRET),
            "{error}"
        );
    }

    #[test]
    fn a_desktop_field_outside_the_allow_list_is_dropped_both_ways() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), "");
        let desktop = json!({
            "settings": {"theme": "dark", "notifyFailed": true, "enabledMods": ["m"], "autoStartDaemon": true},
            "layout": {"sizes": {"left": 2}, "folders": ["x"]},
            "devConnection": "x",
        });
        let text = export(&state, Some(&desktop)).unwrap();
        for dropped in ["enabledMods", "autoStartDaemon", "folders", "devConnection"] {
            assert!(!text.contains(dropped), "{text}");
        }
        let edited = "format = 1\n[desktop.settings]\ntheme = \"dark\"\nenabledMods = [\"m\"]\n";
        let (result, kept) = import(&state, edited, false).unwrap();
        assert_eq!(kept, Some(json!({"settings": {"theme": "dark"}})));
        assert!(result.notices.iter().any(|n| n.contains("enabledMods")));
    }

    #[test]
    fn a_bad_file_writes_nothing_and_an_unknown_key_is_named() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), "");
        let big = format!("format = 1\n#{}\n", "x".repeat(MAX_FILE_BYTES));
        for text in [
            "format = 2\n[pets]\nenabled = false\n",
            "not toml [",
            big.as_str(),
        ] {
            assert!(import(&state, text, false).is_err());
        }
        assert_eq!(user_document(&state).unwrap(), json!({}));
        assert!(!store_path(&state).exists());
        let (result, _) = import(&state, "format = 1\n[daemon]\nport = 1\n", false).unwrap();
        assert!(
            result.notices.iter().any(|n| n.contains("daemon")),
            "{:?}",
            result.notices
        );
    }

    #[test]
    fn an_imported_rule_reaches_a_running_session_and_undo_takes_it_back() {
        use imperium_api::RuleAction;
        use imperium_policy::permissions::Target;
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), "");
        let session = state.permissions().for_session(None);
        let target = Target::Command("ls all".into());
        let file = "format = 1\n[permissions]\nallow = [\"Bash(ls *)\"]\n";
        let (result, _) = import(&state, file, false).unwrap();
        accept(&state, &result.proposals[0].id).unwrap();
        assert_eq!(
            session.evaluate("run_command", &target),
            Some(RuleAction::Allow)
        );
        let change = crate::config_changes::list(&state)[0].id;
        crate::config_changes::undo(&state, change).unwrap();
        assert_ne!(
            session.evaluate("run_command", &target),
            Some(RuleAction::Allow)
        );
    }

    #[test]
    fn accept_and_decline_can_be_undone_and_a_changed_value_refuses_accept() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), "");
        let file = "format = 1\n[permissions]\nallow = [\"Bash(ls *)\"]\n";
        let (result, _) = import(&state, file, false).unwrap();
        let id = result.proposals[0].id.clone();

        let prior = user_document(&state).unwrap();
        accept(&state, &id).unwrap();
        let change = crate::config_changes::list(&state)[0].id;
        crate::config_changes::undo(&state, change).unwrap();
        assert_eq!(
            lookup(&user_document(&state).unwrap(), "permissions.allow")
                .and_then(Json::as_array)
                .map(Vec::len)
                .unwrap_or_default(),
            0,
            "{prior}"
        );

        decline(&state, &id).unwrap();
        let change = crate::config_changes::list(&state)[0].id;
        crate::config_changes::undo(&state, change).unwrap();
        assert_eq!(proposals(&state).unwrap()[0].state, ProposalState::Pending);

        std::fs::write(
            state.paths().user_config_file(),
            "[permissions]\nallow = [\"Bash(ls *)\"]\n",
        )
        .unwrap();
        assert!(accept(&state, &id).unwrap_err().contains("changed since"));
        assert_eq!(proposals(&state).unwrap()[0].state, ProposalState::Pending);
    }

    #[test]
    fn a_reload_enforces_budgets_and_older_rules_without_a_restart() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), "");
        let session = state.permissions().for_session(None);
        std::fs::write(
            state.paths().user_config_file(),
            "[[budgets.limits]]\nid = \"day\"\nwindow = \"daily\"\ntokens = 10\n\
             [[permissions.rules]]\ntool = \"write_file\"\naction = \"deny\"\n",
        )
        .unwrap();
        reload(&state).unwrap();
        assert_eq!(state.budgets().settings().limits[0].id, "day");
        assert!(session.removes_tool("write_file"));
    }
}
