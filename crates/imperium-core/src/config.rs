//! `config.describe` and `config.set`: the settings table from `imperium-config`, read from and
//! written to the user's `config.toml`. The running daemon keeps the settings it started with;
//! each entry's `restart` flag says when a restart is needed for a change to apply.

use imperium_config::{SetError, SettingState, Source};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    ConfigDescribeResult, ConfigEntry, ConfigSetParams, ConfigSetResult, PersonalitiesListResult,
    PersonalitySummary,
};
use imperium_workflow::DEFAULT_PERSONALITY;
use imperium_workflow::personality::Origin;

use crate::state::DaemonState;

/// Every setting as the daemon would load it now (user file and environment, no project).
pub(crate) fn describe(state: &DaemonState) -> Result<ConfigDescribeResult, ErrorObject> {
    let paths = state.paths();
    let config = imperium_config::load(paths, None, std::env::vars())
        .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))?;
    Ok(ConfigDescribeResult {
        entries: imperium_config::describe(&config)
            .iter()
            .map(|setting| applied_entry(state, setting))
            .collect(),
        user_file: paths.user_config_file().display().to_string(),
    })
}

/// Writes one setting to the user file; an invalid change is refused and nothing is saved.
pub(crate) fn set(
    state: &DaemonState,
    params: ConfigSetParams,
) -> Result<ConfigSetResult, ErrorObject> {
    // Changing the working folders' place moves them first; the move saves the setting.
    if params.key == crate::state::WORKSPACES_ROOT_SETTING {
        let path = match &params.value {
            serde_json::Value::Null => "",
            serde_json::Value::String(path) => path,
            _ => {
                return Err(ErrorObject::new(
                    codes::INVALID_PARAMS,
                    "workspaces.root takes a folder path, or null for the default",
                ));
            }
        };
        state
            .move_workspaces(path)
            .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))?;
    }
    // The move above already saved the setting; this writes the same value again to describe it.
    let moved;
    let value = if params.key == crate::state::WORKSPACES_ROOT_SETTING {
        moved = state
            .settings()
            .workspaces
            .root
            .as_ref()
            .map_or(serde_json::Value::Null, |root| {
                serde_json::Value::String(root.display().to_string())
            });
        &moved
    } else {
        &params.value
    };
    // A local model's own setting lives in the app file, which wins over `config.toml` key by
    // key: written there and applied at once, as the model dialog does.
    if let Some((id, setting)) = imperium_config::local_model_key(&params.key) {
        let saved = crate::model_config::set_local_key(state, &id, &setting, value)
            .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))?;
        tracing::info!(key = %params.key, "a client changed a local model's setting in the app file");
        return Ok(local_model_result(&params.key, &id, &setting, saved));
    }
    let qualified;
    let value = if let (true, Some(named)) = (params.key == "models.default", value.as_str()) {
        qualified = qualify_default(state, named)?;
        &qualified
    } else {
        value
    };
    crate::onboarding::refuse_disabled_default(state, &params.key, value)?;
    let updated =
        imperium_config::set_user_setting(state.paths(), &params.key, value, std::env::vars())
            .map_err(|error| {
                let code = match error {
                    SetError::Write { .. } => codes::INTERNAL_ERROR,
                    _ => codes::INVALID_PARAMS,
                };
                ErrorObject::new(code, error.to_string())
            })?;
    tracing::info!(key = %params.key, "a client changed a setting in the user config");
    if params.key == crate::suggestions::SETTING {
        state
            .suggestions()
            .set_enabled(updated.value.as_bool().unwrap_or(true));
    }
    crate::onboarding::apply_setting(state, &params.key);
    Ok(ConfigSetResult {
        // The new name of `harness.select` is applied at once, as the old one is.
        restart: updated.def.restart && updated.def.key != "profile.select",
        overridden: updated.overridden(),
        entry: applied_entry(state, &updated),
    })
}

/// `models.default` as it is stored: a model table id or a bare local model id becomes its
/// `<endpoint>:<model>` spec; a spec naming an unknown endpoint or local model is refused, with
/// the form that works (the same check as `models.use`).
fn qualify_default(state: &DaemonState, named: &str) -> Result<serde_json::Value, ErrorObject> {
    crate::onboarding::spec_of(state, named).map(serde_json::Value::String)
}

/// What `config.set` reports for a local model's own setting: saved in the app file, in effect
/// at once (no restart; a loaded model restarts with it when it must).
fn local_model_result(
    key: &str,
    id: &str,
    setting: &str,
    saved: serde_json::Value,
) -> ConfigSetResult {
    let kind = match &saved {
        serde_json::Value::Bool(_) => "bool",
        serde_json::Value::Number(number) if number.is_i64() || number.is_u64() => "integer",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::Array(_) => "string_list",
        _ => "string",
    };
    ConfigSetResult {
        entry: ConfigEntry {
            key: key.into(),
            section: "runtime.llamacpp.models".into(),
            label: format!("{id}: {setting}"),
            description: format!(
                "The {setting} setting of local model {id}, saved in models.toml."
            ),
            kind: kind.into(),
            options: Vec::new(),
            default: serde_json::Value::Null,
            value: saved,
            source: "app".into(),
            restart: false,
        },
        restart: false,
        overridden: false,
    }
}

/// `personalities.list`: what `policy.personality` may name, each id as the file that wins.
pub(crate) fn personalities(state: &DaemonState) -> PersonalitiesListResult {
    let mut warnings = Vec::new();
    let sources = state.personality_sources();
    let listed = sources.list_with_warnings(&mut warnings);
    // The list has nowhere to show these; the daemon log does.
    for warning in warnings {
        tracing::warn!("{warning}");
    }
    PersonalitiesListResult {
        personalities: listed
            .into_iter()
            .map(|info| PersonalitySummary {
                source: info.origin.kind().into(),
                pack: match info.origin {
                    Origin::Pack(name) => Some(name),
                    Origin::Local | Origin::BuiltIn => None,
                },
                has_voice: crate::voice_profile::find(&sources, &info.id).is_some(),
                id: info.id,
                name: info.name,
                overrides: info.overrides,
            })
            .collect(),
        default: DEFAULT_PERSONALITY.into(),
    }
}

/// [`entry`] as the running daemon applies it: an `isolation.tier` no layer sets shows the tier
/// the daemon resolved for this machine, not the built-in placeholder.
fn applied_entry(daemon: &DaemonState, state: &SettingState) -> ConfigEntry {
    let mut entry = entry(state);
    if state.def.key == "isolation.tier" && state.source == Source::Default {
        let tier = serde_json::Value::String(daemon.settings().isolation.tier.clone());
        entry.default = tier.clone();
        entry.value = tier;
    }
    // Whatever the global value is: an environment can turn code mode on while it is off here.
    if state.def.key == "harness.code_mode"
        && let Some(reason) = crate::code_mode::unavailable(imperium_config::HarnessMode::On)
    {
        entry.description = format!("{} {reason}", entry.description);
    }
    // A mode the user turned off is offered by no picker.
    if state.def.key == "permissions.mode" {
        let settings = daemon.settings();
        entry.options.retain(|option| {
            option
                .parse::<imperium_api::PermissionMode>()
                .map_or(true, |mode| {
                    settings.permissions.disabled_by(mode).is_none()
                })
        });
    }
    entry
}

fn entry(state: &SettingState) -> ConfigEntry {
    let def = state.def;
    ConfigEntry {
        key: def.key.into(),
        section: def.section().into(),
        label: def.label.into(),
        description: def.description.into(),
        kind: def.kind.as_str().into(),
        options: def
            .options
            .iter()
            .map(|option| option.to_string())
            .collect(),
        default: state.default.clone(),
        value: state.value.clone(),
        source: state.source.kind().into(),
        restart: def.restart,
    }
}
