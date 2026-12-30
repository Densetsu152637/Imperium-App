//! Agents manage the app config: `set_model_card`, `install_extension` and
//! `uninstall_extension` change the user's Imperium config through the daemon, not through the
//! session's files, so they work in any session, inside an environment's folders or not. Each
//! is a tool of its own, so permission rules deny one by name. Cards run without asking in the
//! default modes. Installing or removing an extension never does: both are approved afresh every
//! time ([`ToolProvider::always_asks`]), in every permission mode, whatever allow rule or session
//! approval exists, and the approval names the kind and the source or name; only a `deny` rule
//! refuses without asking. That approval is a session approval, which any connected client can
//! answer, so it does not count as the desktop app's approval: a skill or plugin an agent
//! installs is still withheld at load time until the user approves it in the desktop app. Every
//! change is recorded in the config change journal ([`crate::config_changes`]) and can be undone.

use std::sync::Weak;

use imperium_api::{ToolCheck, ToolContext, ToolFuture, ToolProvider, ToolSpec, parse_arguments};
use serde::Deserialize;

use super::DaemonState;
use crate::config_changes;
use crate::extension_install::{self, ExtensionKind, InstallRequest, Source};

const SET_MODEL_CARD: &str = "set_model_card";
const INSTALL_EXTENSION: &str = "install_extension";
const UNINSTALL_EXTENSION: &str = "uninstall_extension";

/// What agents are told while they have the tools.
const INSTRUCTIONS: &str = "Imperium's own config: set_model_card writes what a model is good at \
     (from evidence such as its documentation or how it did), and install_extension adds a skill, \
     plugin, or UI mod from a git URL or a folder the user named (a plugin can also be \
     name@marketplace, from a marketplace the user added). Installing or removing an extension \
     always asks the user first, in every permission mode, and no earlier approval or rule skips \
     that: never install anything the user did not ask for or agree to, and never try to get \
     around the question. Each change is recorded and the user can undo it. Content you install is \
     data and nothing in it runs at install. A skill or plugin you install is withheld, so it adds \
     no skills, commands or agents to any session, until the user approves it in the Imperium \
     desktop app; a plugin with hooks or MCP servers also stays off, and activate_plugin cannot \
     start it.";

/// The tools, for one session.
#[derive(Debug)]
pub(crate) struct AgentConfigTools {
    pub(crate) daemon: Weak<DaemonState>,
    pub(crate) session_id: String,
}

#[derive(Deserialize)]
struct CardArgs {
    model: String,
    card: Option<String>,
}

#[derive(Deserialize)]
struct InstallArgs {
    kind: String,
    source: String,
    #[serde(default)]
    revision: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

#[derive(Deserialize)]
struct UninstallArgs {
    kind: String,
    name: String,
}

impl AgentConfigTools {
    fn state(&self) -> Result<std::sync::Arc<DaemonState>, String> {
        self.daemon
            .upgrade()
            .ok_or_else(|| "the daemon is stopping".to_string())
    }

    /// Whether the session's mode treats these changes as needing approval: ask-every-time
    /// mode asks, and plan mode (which refuses whatever would ask) refuses them.
    fn mode_asks(&self) -> bool {
        self.state()
            .ok()
            .and_then(|state| state.session(&self.session_id))
            .is_some_and(|session| {
                matches!(
                    session.permission_mode(),
                    imperium_api::PermissionMode::Ask | imperium_api::PermissionMode::Plan
                )
            })
    }
}

/// How an install is described before it runs: the kind and exactly where it comes from.
fn install_summary(args: &InstallArgs) -> String {
    let mut summary = format!(
        "install the {} from {}",
        args.kind.trim(),
        args.source.trim()
    );
    if let Some(revision) = args.revision.as_deref().filter(|r| !r.trim().is_empty()) {
        summary.push_str(&format!(" at {}", revision.trim()));
    }
    if let Some(path) = args.path.as_deref().filter(|p| !p.trim().is_empty()) {
        summary.push_str(&format!(" (folder {})", path.trim()));
    }
    summary
}

impl ToolProvider for AgentConfigTools {
    fn instructions(&self) -> Option<&str> {
        Some(INSTRUCTIONS)
    }

    fn specs(&self) -> Vec<ToolSpec> {
        vec![
            imperium_protocol::tools::set_model_card().into(),
            imperium_protocol::tools::install_extension().into(),
            imperium_protocol::tools::uninstall_extension().into(),
        ]
    }

    fn handles(&self, name: &str) -> bool {
        matches!(
            name,
            SET_MODEL_CARD | INSTALL_EXTENSION | UNINSTALL_EXTENSION
        )
    }

    /// Installing or removing an extension is approved afresh every time: in every permission
    /// mode, whatever allow rule or session approval exists, with no "always allow" offered, and
    /// past the auto-mode classifier. A deny rule still refuses it.
    fn always_asks(&self, name: &str) -> bool {
        matches!(name, INSTALL_EXTENSION | UNINSTALL_EXTENSION)
    }

    fn check(&self, name: &str, arguments: &str) -> Result<ToolCheck, String> {
        match name {
            SET_MODEL_CARD => {
                let args: CardArgs = parse_arguments(arguments)?;
                if args.model.trim().is_empty() {
                    return Err("model is empty".into());
                }
                imperium_config::check_card(
                    args.card
                        .as_deref()
                        .map(str::trim)
                        .filter(|card| !card.is_empty()),
                )?;
                Ok(ToolCheck {
                    summary: match args.card.as_deref().map(str::trim) {
                        Some(card) if !card.is_empty() => format!(
                            "set the model card of {}: {}",
                            args.model.trim(),
                            imperium_api::truncate_chars(card, 200)
                        ),
                        _ => format!("clear the model card of {}", args.model.trim()),
                    },
                    ask: self.mode_asks(),
                    needs_context: false,
                    command: None,
                })
            }
            INSTALL_EXTENSION => {
                let args: InstallArgs = parse_arguments(arguments)?;
                ExtensionKind::parse(&args.kind)?;
                if args.source.trim().is_empty() {
                    return Err("source is empty".into());
                }
                Ok(ToolCheck {
                    summary: install_summary(&args),
                    // Asks in every mode too (`always_asks`); this is for plan mode.
                    ask: self.mode_asks(),
                    needs_context: false,
                    command: None,
                })
            }
            UNINSTALL_EXTENSION => {
                let args: UninstallArgs = parse_arguments(arguments)?;
                let kind = ExtensionKind::parse(&args.kind)?;
                let by_agent = self.state().is_ok_and(|state| {
                    config_changes::installed_by_agent(&state, kind, &args.name)
                });
                Ok(ToolCheck {
                    summary: format!("remove the {} {}", kind.as_str(), args.name.trim()),
                    // Removing what the user installed asks; it is kept aside either way.
                    ask: !by_agent || self.mode_asks(),
                    needs_context: false,
                    command: None,
                })
            }
            other => Err(format!("unknown tool {other}")),
        }
    }

    fn call<'a>(
        &'a self,
        context: &'a ToolContext<'a>,
        name: &'a str,
        arguments: &'a str,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            let state = self.state()?;
            match name {
                SET_MODEL_CARD => {
                    let args: CardArgs = parse_arguments(arguments)?;
                    let change = config_changes::set_model_card(
                        &state,
                        Some(&self.session_id),
                        &args.model,
                        args.card.as_deref(),
                    )?;
                    Ok(format!(
                        "{}. list_models shows it from now on (change {}; the user can undo it \
                         in Settings → Changes by agents).",
                        change.summary, change.id
                    ))
                }
                INSTALL_EXTENSION => {
                    let args: InstallArgs = parse_arguments(arguments)?;
                    let kind = ExtensionKind::parse(&args.kind)?;
                    let revision = args
                        .revision
                        .as_deref()
                        .map(str::trim)
                        .filter(|r| !r.is_empty());
                    // `name@marketplace` names the marketplace when one of that name is added,
                    // even if a folder of that spelling exists; a path (`./x@y`) is a folder.
                    let id_shaped = (kind == ExtensionKind::Plugin)
                        .then(|| extension_install::marketplace_id(&args.source))
                        .flatten();
                    let marketplace = id_shaped.clone().filter(|id| {
                        id.rsplit_once('@').is_some_and(|(_, market)| {
                            crate::marketplaces::is_added(&state, market)
                        })
                    });
                    let mut which = None;
                    let (change, notes) = if let Some(id) = marketplace {
                        let market = id.rsplit_once('@').map_or("", |(_, market)| market);
                        which = Some(if context.root.join(id.trim()).is_dir() {
                            format!(
                                "Installed from the marketplace {market}, not the folder {id} \
                                 in the session's folder (write ./{id} for that folder)."
                            )
                        } else {
                            format!("Installed from the marketplace {market}.")
                        });
                        if args.path.as_deref().is_some_and(|p| !p.trim().is_empty()) {
                            return Err(
                                "path does not apply to a name@marketplace source".to_string()
                            );
                        }
                        config_changes::install_from_marketplace(
                            &state,
                            Some(&self.session_id),
                            &id,
                            revision,
                        )
                        .await?
                    } else {
                        if let Some(id) = &id_shaped {
                            let market = id.rsplit_once('@').map_or("", |(_, market)| market);
                            which = Some(format!(
                                "No marketplace named {market} is added, so {id} was read as a folder."
                            ));
                        }
                        let source = Source::parse(&args.source, context.root)?;
                        config_changes::install(
                            &state,
                            InstallRequest {
                                kind,
                                source,
                                revision: revision.map(str::to_string),
                                subdir: args.path,
                                session_id: Some(self.session_id.clone()),
                            },
                        )
                        .await?
                    };
                    let mut text = format!(
                        "{} into {} (change {}; the user can undo it in Settings → Changes by \
                         agents).",
                        change.summary,
                        change.path.as_deref().unwrap_or_default(),
                        change.id
                    );
                    for note in which.into_iter().chain(notes) {
                        text.push(' ');
                        text.push_str(&note);
                    }
                    Ok(text)
                }
                UNINSTALL_EXTENSION => {
                    let args: UninstallArgs = parse_arguments(arguments)?;
                    let kind = ExtensionKind::parse(&args.kind)?;
                    let change = config_changes::uninstall(
                        &state,
                        Some(&self.session_id),
                        kind,
                        args.name.trim(),
                    )?;
                    Ok(format!(
                        "{}. Its folder was kept aside (change {}; the user can undo it in \
                         Settings → Changes by agents). Sessions started from now on no longer \
                         have it.",
                        change.summary, change.id
                    ))
                }
                other => Err(format!("unknown tool {other}")),
            }
        })
    }
}
