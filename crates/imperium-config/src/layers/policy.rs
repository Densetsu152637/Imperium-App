//! Which settings each source may supply before the layers are merged.

use imperium_api::SPAWNED_MARK;
use toml::Value;

use super::{Config, ENV_PREFIX, ENV_SEPARATOR, Layer, Source, section, section_mut};

/// Filters the environment in source order, then limits its caps to the settings already read.
pub(super) fn environment_layers(
    user_layers: &[Layer],
    env: impl IntoIterator<Item = (String, String)>,
    warnings: &mut Vec<String>,
) -> Vec<Layer> {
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
    narrow_limits(user_layers, variables, warnings)
}

fn environment_key(name: &str) -> String {
    name.strip_prefix(ENV_PREFIX)
        .unwrap_or(name)
        .split(ENV_SEPARATOR)
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join(".")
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
            let key = environment_key(name);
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
            let key = environment_key(name);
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
pub(super) fn without_schedules(mut layer: Layer, warnings: &mut Vec<String>) -> Layer {
    if layer.table.remove("schedules").is_some() {
        warnings.push(format!(
            "{}: ignored schedules: they are read only from your own config.toml",
            layer.source
        ));
    }
    layer
}

/// `layer` without the [`USER_ONLY_SETTINGS`], each one it held named in `warnings`.
pub(super) fn without_user_only(layer: Layer, warnings: &mut Vec<String>) -> Layer {
    without_keys(
        layer,
        USER_ONLY_SETTINGS,
        |_| "read only from your own config.toml and the environment".to_string(),
        warnings,
    )
}

/// `layer` without the [`ENVIRONMENT_ONLY_SETTINGS`], each one it held named in `warnings`.
pub(super) fn without_environment_only(layer: Layer, warnings: &mut Vec<String>) -> Layer {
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
