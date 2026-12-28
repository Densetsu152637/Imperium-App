//! Approving a plugin: the one place the desktop app asks the daemon to count an approval
//! (docs/06-extensibility.md#plugin-marketplaces, docs/07-desktop-ui.md#plugin-approval-implemented).
//!
//! The daemon counts an approval only from this app's own process, over the local socket, after a
//! challenge it issued to the same connection. So the whole flow stays in Rust and the webview
//! only triggers it:
//!
//! 1. the command is callable only from the app's own windows (`own_window`, and the access
//!    control list: `build.rs` and `capabilities/default.json`);
//! 2. the app's own environment is checked at start for the loader and WebView2 overrides the
//!    daemon refuses in a peer (it reads no peer environment on Windows); if one is set nothing
//!    is sent;
//! 3. the app connects on the local socket, never loopback TCP (`local_socket`), and asks the
//!    daemon for the plugin's preview (`plugins.inspect`, or `plugins.inspect_folder` for an
//!    installed folder that did not come from a marketplace);
//! 4. a native dialog (`tauri-plugin-dialog`) shows what the daemon's preview says the plugin runs
//!    (`dialog_text`), never text the webview supplied;
//! 5. on *Approve* the app installs or updates the plugin when asked, requests a challenge for the
//!    preview's hash and digest and answers it with `plugins.approve`, all on that one connection.
//!
//! The challenge is requested after the click rather than before the dialog: it lives two minutes,
//! and a plugin being installed has no folder to challenge before that. The daemon refuses a
//! challenge, and an approval, whose folder does not have the previewed hash and digest, so what
//! the dialog showed is what is approved.

use std::time::Duration;

use imperium_client::Client;
use imperium_config::Paths;
use imperium_protocol::discovery::{DaemonEndpoint, read_endpoint};
use imperium_protocol::methods::{
    InstalledPlugin, Method, Peer, PluginPreview, PluginsApprovalChallenge,
    PluginsApprovalChallengeParams, PluginsApprove, PluginsApproveParams, PluginsInspect,
    PluginsInspectFolder, PluginsInspectFolderParams, PluginsInspectParams, PluginsInstall,
    PluginsInstallParams, PluginsList, PluginsListParams, PluginsUpdate, PluginsUpdateParams,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Runtime, WebviewWindow};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

/// How long connecting and the handshake may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a call that fetches a plugin (inspect, install, update) may take.
const FETCH_TIMEOUT: Duration = Duration::from_secs(180);
/// How long a quick call (list, challenge) may take.
const QUICK_TIMEOUT: Duration = Duration::from_secs(15);
/// How long the approval may take: the daemon may raise an OS prompt first (stage 8c).
const APPROVE_TIMEOUT: Duration = Duration::from_secs(300);
/// The longest name or environment the command takes.
const MAX_TEXT: usize = 256;
/// The most lines one dialog page shows, header included. Windows and GTK message boxes do not
/// scroll, so a longer page would run off the screen.
const PAGE_LINES: usize = 40;
/// Where a displayed line is broken; each continuation starts with `↳ ` and counts toward the page.
const WRAP: usize = 100;
/// The most pages a summary may take. A plugin that needs more is refused rather than shown cut
/// short: an approval must be for everything the dialog listed.
const MAX_PAGES: usize = 10;
/// Marks a line continued from the one above.
const CONTINUED: &str = "↳ ";

/// What the approval is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Install a marketplace plugin (`name@marketplace`), then approve it.
    Install,
    /// Replace the installed plugin with the marketplace's current content, then approve it.
    Update,
    /// Approve the plugin as installed, which must be what the marketplace offers now.
    Approve,
}

/// What the webview is told. It carries nothing the daemon's challenge or the dialog held.
#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub struct Outcome {
    /// The daemon recorded an approval.
    pub approved: bool,
    /// The recorded kind: `counted`, `dialog-only` or `dev`.
    pub kind: Option<String>,
    /// Why nothing was recorded.
    pub reason: Option<String>,
    /// The user closed the dialog without approving: nothing was installed or recorded.
    pub cancelled: bool,
    /// This call installed or replaced the plugin's folder (whether or not it was then approved).
    pub installed: bool,
}

impl Outcome {
    fn refused(reason: impl Into<String>) -> Self {
        Self {
            reason: Some(reason.into()),
            ..Self::default()
        }
    }
}

/// The app's own environment as it was at start: the first variable the daemon would refuse in
/// a peer (`imperium_ipc::refused_variable`, the daemon's own list), if any.
pub struct Guard {
    refused: Option<String>,
}

impl Guard {
    /// The first variable in the app's environment that the daemon would refuse in a peer.
    pub fn refused(&self) -> Option<&str> {
        self.refused.as_deref()
    }

    /// Reads this process's environment.
    pub fn capture() -> Self {
        let names: Vec<String> = std::env::vars_os()
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        Self::from_names(names.iter().map(String::as_str))
    }

    pub(crate) fn from_names<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        Self {
            refused: imperium_ipc::refused_variable(names),
        }
    }
}

/// The windows that may call `plugin_approve`: the main window and the detached panels. A mod
/// frame is no window of its own, and the access control list gives it no permission.
pub(crate) fn own_window(label: &str) -> bool {
    label == "main"
        || label
            .strip_prefix("panel-")
            .is_some_and(|rest| !rest.is_empty())
}

/// A name or environment the webview named: not empty, short, with no control characters.
fn plain(value: &str, what: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > MAX_TEXT || value.chars().any(char::is_control) {
        return Err(format!(
            "{what} must be 1 to {MAX_TEXT} characters of plain text"
        ));
    }
    Ok(value.to_string())
}

/// The daemon's local socket, or why there is none. Approvals are never sent over loopback TCP,
/// which the daemon would refuse and which any local process could reach.
fn local_socket(endpoint: &DaemonEndpoint) -> Result<&str, String> {
    endpoint
        .socket
        .as_deref()
        .filter(|socket| !socket.is_empty())
        .ok_or_else(|| {
            "the daemon serves no local socket (turned off by `daemon.socket`, or it could not open \
             it; see the daemon log), and approvals are taken only over it, never over loopback TCP"
                .to_string()
        })
}

fn inspect_params(id: &str) -> PluginsInspectParams {
    PluginsInspectParams {
        id: id.to_string(),
        revision: None,
    }
}

fn inspect_folder_params(name: &str) -> PluginsInspectFolderParams {
    PluginsInspectFolderParams {
        name: name.to_string(),
        kind: None,
    }
}

/// The preview of an installed skill folder (`<config>/skills/<name>`), which an agent installed.
fn inspect_skill_params(name: &str) -> PluginsInspectFolderParams {
    PluginsInspectFolderParams {
        name: name.to_string(),
        kind: Some("skill".to_string()),
    }
}

/// The `kind` of the challenge and approval: `skill` when the daemon's own preview is of a skill
/// folder, so what is approved is what the dialog showed, never what the webview named.
fn approval_kind(preview: &PluginPreview) -> Option<String> {
    (preview.source_kind == "skill").then(|| "skill".to_string())
}

/// The install of exactly the content the dialog showed: the daemon refuses another hash.
fn install_params(preview: &PluginPreview, environment: Option<&str>) -> PluginsInstallParams {
    PluginsInstallParams {
        id: preview.id.clone(),
        sha256: preview.sha256.clone(),
        revision: None,
        environment: environment.map(str::to_string),
        approve: None,
    }
}

fn update_params(preview: &PluginPreview) -> PluginsUpdateParams {
    PluginsUpdateParams {
        name: preview.id.clone(),
        sha256: preview.sha256.clone(),
    }
}

/// The challenge for the previewed hash and digest, never for values the webview sent.
fn challenge_params(name: &str, preview: &PluginPreview) -> PluginsApprovalChallengeParams {
    PluginsApprovalChallengeParams {
        name: name.to_string(),
        sha256: preview.sha256.clone(),
        runs_digest: preview.runs_digest.clone(),
        kind: approval_kind(preview),
    }
}

fn approve_params(name: &str, preview: &PluginPreview, challenge: &str) -> PluginsApproveParams {
    PluginsApproveParams {
        name: name.to_string(),
        sha256: preview.sha256.clone(),
        runs_digest: preview.runs_digest.clone(),
        challenge: challenge.to_string(),
        kind: approval_kind(preview),
    }
}

/// Whether the preview is something this action can approve.
fn check_preview(action: Action, preview: &PluginPreview) -> Result<(), String> {
    // A folder that adds only agents, skills or commands is approved too when it is withheld: an
    // agent installed it, and what it adds reaches every later session. A marketplace plugin with
    // no code loads without approval, so there is nothing to approve.
    let folder =
        action == Action::Approve && matches!(preview.source_kind.as_str(), "folder" | "skill");
    if preview.hooks.is_empty()
        && preview.servers.is_empty()
        && preview.harnesses.is_empty()
        && !folder
    {
        return Err(format!(
            "{} runs no hook, server or harness, so there is nothing to approve",
            preview.id
        ));
    }
    match (action, &preview.installed) {
        (Action::Install, Some(_)) => Err(format!(
            "{} is already installed: update it, or approve it as installed",
            preview.id
        )),
        (Action::Update, None) => Err(format!("{} is not installed", preview.id)),
        (Action::Update, Some(installed)) if installed.same_content => Err(format!(
            "{} is already up to date: approve it as installed",
            preview.id
        )),
        (Action::Approve, None) => Err(format!("{} is not installed", preview.id)),
        (Action::Approve, Some(installed))
            if !installed.same_content && preview.source_kind != "skill" =>
        {
            Err(format!(
                "the installed copy of {} is not what its marketplace offers now: update it first",
                preview.id
            ))
        }
        _ => Ok(()),
    }
}

/// Shows a value on one line, with control characters and the characters that reorder or hide
/// text written out (and a backslash doubled), so a command line cannot change how the dialog reads.
pub(crate) fn show(value: &str) -> String {
    let mut shown = String::with_capacity(value.len());
    for c in value.chars() {
        let hidden = c.is_control()
            || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}');
        if c == '\\' {
            // A real backslash is doubled, so a plugin cannot write something that reads as an
            // escape this function made (`\u{202e}`), and `wrap` can tell the two apart.
            shown.push_str("\\\\");
        } else if hidden {
            match c {
                '\n' => shown.push_str("\\n"),
                '\r' => shown.push_str("\\r"),
                '\t' => shown.push_str("\\t"),
                _ => shown.push_str(&format!("\\u{{{:04x}}}", u32::from(c))),
            }
        } else {
            shown.push(c);
        }
    }
    shown
}

/// What the dialog says below its header, from the daemon's preview alone: where the plugin came
/// from, every hook and server command line with launchers flagged, and what the servers use.
fn summary(preview: &PluginPreview) -> String {
    let mut text = String::new();
    if preview.hooks.is_empty() && preview.servers.is_empty() && preview.harnesses.is_empty() {
        text.push_str(&format!(
            "Approving lets this {} add the agents, skills and commands listed below to every \
             later session, which follow what they say. It runs no hook or server.\n\n",
            kind_word(preview)
        ));
    } else {
        text.push_str(
            "Approving lets this plugin run the commands below on your computer, outside \
             Imperium's tool sandbox, with your permissions.\n\n",
        );
    }
    text.push_str(&format!(
        "Source: {} {}\n",
        show(&preview.source_kind),
        show(&preview.source)
    ));
    if let Some(commit) = &preview.commit {
        text.push_str(&format!("Commit: {}\n", show(commit)));
    }
    if preview.launcher {
        text.push_str(
            "\nFLAGGED: it starts a launcher (npx, uvx, @latest or similar) that downloads and runs \
             more code when it starts. That code is not in the hash above.\n",
        );
    }
    if !preview.hooks.is_empty() {
        text.push_str(&format!("\nHooks ({}):\n", preview.hooks.len()));
        for hook in &preview.hooks {
            let what = match (&hook.url, hook.command.is_empty()) {
                (Some(url), true) => format!("HTTP {}", show(url)),
                _ => show(&hook.command),
            };
            text.push_str(&format!(
                "  {} [{}]: {}{}\n",
                show(&hook.event),
                show(&hook.matcher),
                what,
                if hook.launcher { "  (LAUNCHER)" } else { "" }
            ));
        }
    }
    if !preview.harnesses.is_empty() {
        text.push_str(&format!(
            "\nRatio harnesses ({}), which run with the plugin's trust:\n",
            preview.harnesses.len()
        ));
        for harness in &preview.harnesses {
            text.push_str(&format!("  {}\n", show(harness)));
        }
    }
    if !preview.servers.is_empty() {
        text.push_str(&format!("\nMCP servers ({}):\n", preview.servers.len()));
        for server in &preview.servers {
            let what = match (&server.command, &server.url) {
                (Some(command), _) => std::iter::once(command.as_str())
                    .chain(server.args.iter().map(String::as_str))
                    .map(show)
                    .collect::<Vec<_>>()
                    .join(" "),
                (None, Some(url)) => format!("HTTP {}", show(url)),
                (None, None) => String::new(),
            };
            text.push_str(&format!(
                "  {} ({}): {}{}\n",
                show(&server.name),
                show(&server.transport),
                what,
                if server.launcher { "  (LAUNCHER)" } else { "" }
            ));
            // What the server is given or reads: variable and header names (never values).
            let mut needs = Vec::new();
            for (label, names) in [
                ("environment", &server.env_names),
                ("headers", &server.header_names),
                ("variables", &server.variables),
            ] {
                if !names.is_empty() {
                    let names: Vec<String> = names.iter().map(|name| show(name)).collect();
                    needs.push(format!("{label}: {}", names.join(", ")));
                }
            }
            if !needs.is_empty() {
                text.push_str(&format!("    uses {}\n", needs.join("; ")));
            }
        }
    }
    for (title, names) in [
        ("Skills", &preview.skills),
        ("Commands", &preview.commands),
        ("Agents", &preview.agents),
    ] {
        if !names.is_empty() {
            let shown: Vec<String> = names.iter().map(|name| show(name)).collect();
            text.push_str(&format!(
                "\n{title} ({}): {}\n",
                shown.len(),
                shown.join(", ")
            ));
        }
    }
    for note in &preview.notes {
        text.push_str(&format!("\nNote: {}\n", show(note)));
    }
    text
}

/// What the dialog calls the thing approved: a skill, or a plugin.
fn kind_word(preview: &PluginPreview) -> &'static str {
    if preview.source_kind == "skill" {
        "skill"
    } else {
        "plugin"
    }
}

/// The length of the escape `show` wrote at the start of `text` (which starts with a backslash):
/// `\\`, `\n`, `\r`, `\t`, or `\u{` and one to six hex digits and `}`. Anything else is an ordinary
/// character, so text that only looks like an escape cannot make an unbreakable piece.
fn escape_len(text: &str) -> usize {
    let bytes = text.as_bytes();
    match bytes.get(1) {
        Some(b'\\' | b'n' | b'r' | b't') => 2,
        Some(b'u') if bytes.get(2) == Some(&b'{') => {
            let digits = bytes[3..]
                .iter()
                .take_while(|byte| byte.is_ascii_hexdigit())
                .count();
            if (1..=6).contains(&digits) && bytes.get(3 + digits) == Some(&b'}') {
                4 + digits
            } else {
                1
            }
        }
        _ => 1,
    }
}

/// Breaks a line longer than [`WRAP`] characters, marking each continuation with `↳`. Never splits
/// inside a written-out escape (`\n`, `\u{202e}`), so escaped text stays escaped across the break.
fn wrap(line: &str) -> Vec<String> {
    let mut atoms: Vec<&str> = Vec::new();
    let mut rest = line;
    while let Some(first) = rest.chars().next() {
        let length = if first == '\\' {
            escape_len(rest)
        } else {
            first.len_utf8()
        };
        atoms.push(&rest[..length]);
        rest = &rest[length..];
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut width = 0;
    for atom in atoms {
        let size = atom.chars().count();
        if width + size > WRAP && width > 0 {
            lines.push(std::mem::replace(&mut current, CONTINUED.to_string()));
            width = CONTINUED.chars().count();
        }
        current.push_str(atom);
        width += size;
    }
    lines.push(current);
    lines
}

/// One native message box: its title and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Page {
    title: String,
    text: String,
}

/// What the dialog shows, as pages of at most [`PAGE_LINES`] lines (long lines wrapped, and counted
/// wrapped). Every page repeats the plugin id and the content hash the approval is bound to. A
/// summary of more than [`MAX_PAGES`] pages is refused, so nothing the plugin runs is left out.
fn dialog_pages(action: Action, preview: &PluginPreview) -> Result<Vec<Page>, String> {
    let verb = match action {
        Action::Install => "Install and approve",
        Action::Update => "Update and approve",
        Action::Approve => "Approve",
    };
    let mut header = wrap(&format!("{verb} {}?", show(&preview.id)));
    header.extend(wrap(&format!(
        "Content hash (SHA-256): {}",
        show(&preview.sha256)
    )));
    header.push(String::new());
    let room = PAGE_LINES.saturating_sub(header.len());
    let id = &preview.id;
    if room < 5 {
        return Err(format!(
            "{id} cannot be approved here: its name is too long to show. Read it with `imperium plugin inspect {id}`"
        ));
    }
    let body: Vec<String> = summary(preview).lines().flat_map(wrap).collect();
    let mut chunks: Vec<Vec<String>> = Vec::new();
    for line in body {
        let full = chunks.last().is_none_or(|chunk| chunk.len() >= room);
        if !full {
            if let Some(chunk) = chunks.last_mut() {
                chunk.push(line);
            }
        } else if !(line.is_empty() && !chunks.is_empty()) {
            // A page does not open with a blank line.
            chunks.push(vec![line]);
        }
    }
    if chunks.len() > MAX_PAGES {
        return Err(format!(
            "{id} cannot be approved here: its summary takes {} pages and the dialog shows at most \
             {MAX_PAGES}. Read it with `imperium plugin inspect {id}`",
            chunks.len()
        ));
    }
    let count = chunks.len();
    Ok(chunks
        .into_iter()
        .enumerate()
        .map(|(index, chunk)| Page {
            title: if count == 1 {
                format!("Approve {}", kind_word(preview))
            } else {
                format!(
                    "Approve {} - page {} of {count}",
                    kind_word(preview),
                    index + 1
                )
            },
            text: header
                .iter()
                .chain(&chunk)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("\n"),
        })
        .collect())
}

/// Shows each page in turn with `show(page, last)`, which answers `true` for *Next* or *Approve*.
/// Stops at the first *Cancel*; `true` only when every page, the last included, was accepted.
async fn confirm_pages<F, Fut>(pages: &[Page], mut show: F) -> bool
where
    F: FnMut(&Page, bool) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for (index, page) in pages.iter().enumerate() {
        if !show(page, index + 1 == pages.len()).await {
            return false;
        }
    }
    true
}

/// Calls one daemon method, giving up after `limit`.
pub(crate) async fn ask<M: Method>(
    client: &mut Client,
    params: M::Params,
    limit: Duration,
) -> Result<M::Result, String> {
    match tokio::time::timeout(limit, client.call::<M>(params)).await {
        Ok(result) => result.map_err(|error| error.to_string()),
        Err(_) => Err(format!("{} did not answer in time", M::NAME)),
    }
}

/// The daemon on this computer's local socket, as its endpoint file records it.
pub(crate) fn local_endpoint() -> Result<DaemonEndpoint, String> {
    let file = Paths::from_env()
        .map_err(|error| error.to_string())?
        .daemon_endpoint_file();
    read_endpoint(&file).map_err(|error| error.to_string())
}

/// This app's own connection to the daemon, on its local socket.
pub(crate) async fn connect(version: String) -> Result<Client, String> {
    let endpoint = local_endpoint()?;
    let socket = local_socket(&endpoint)?;
    let peer = Peer {
        name: "imperium-desktop".into(),
        version,
    };
    let connecting = Client::connect_socket(socket, &endpoint.token, Some(endpoint.pid), peer);
    match tokio::time::timeout(CONNECT_TIMEOUT, connecting).await {
        Ok(result) => result.map_err(|error| error.to_string()),
        Err(_) => Err("imperium-core did not answer on its local socket in time".into()),
    }
}

/// What the webview named: a marketplace plugin, by its `name@marketplace`, or an installed
/// folder that did not come from a marketplace, by the folder's name.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Marketplace(String),
    Folder(String),
    /// The folder of an installed skill, by name.
    Skill(String),
}

/// The folder's own name: the last part of the path `plugins.list` shows.
fn folder_name(plugin: &InstalledPlugin) -> Option<String> {
    std::path::Path::new(&plugin.folder)
        .file_name()
        .map(|folder| folder.to_string_lossy().into_owned())
}

/// What the webview's `name` means among `plugins`: an id, else a folder name, else a plugin name.
/// A plugin with an id is previewed from its marketplace; one without (a pre-existing or
/// unrecorded folder) only by its folder, and only to approve it.
fn pick_target(action: Action, plugins: &[InstalledPlugin], name: &str) -> Result<Target, String> {
    // A name that fits more than one plugin (one's id or plugin name, another's folder) is not
    // guessed at.
    let mut fits = plugins.iter().filter(|plugin| {
        plugin.id.as_deref() == Some(name)
            || folder_name(plugin).as_deref() == Some(name)
            || plugin.name == name
    });
    let found = fits.next();
    if fits.next().is_some() {
        return Err(format!(
            "{name} names more than one installed plugin: use its id or its folder name"
        ));
    }
    match found {
        Some(plugin) => match (&plugin.id, folder_name(plugin)) {
            // An agent's `name@marketplace` plugin is approved from its folder, whose preview
            // carries the hash and digest the load-time gate computes (the marketplace preview
            // is of what the marketplace offers, and has no code to show for a plugin without).
            (Some(_), Some(folder))
                if action == Action::Approve && plugin.origin.as_deref() == Some("agent") =>
            {
                Ok(Target::Folder(folder))
            }
            (Some(id), _) => Ok(Target::Marketplace(id.clone())),
            (None, Some(folder)) if action == Action::Approve => Ok(Target::Folder(folder)),
            (None, _) => Err(format!(
                "{name} did not come from a marketplace, so there is nothing to update"
            )),
        },
        None if name.contains('@') => Ok(Target::Marketplace(name.to_string())),
        None => Err(format!("no plugin {name} is installed")),
    }
}

async fn resolve_target(client: &mut Client, action: Action, name: &str) -> Result<Target, String> {
    if action == Action::Install {
        return if name.contains('@') {
            Ok(Target::Marketplace(name.to_string()))
        } else {
            Err("an install names the plugin as name@marketplace".into())
        };
    }
    let listed = ask::<PluginsList>(client, PluginsListParams::default(), QUICK_TIMEOUT).await?;
    pick_target(action, &listed.plugins, name)
}

/// Shows one page as a native box and waits for the answer: *Next* (or *Approve* on the last page)
/// is `true`, *Cancel* or closing the box is `false`.
async fn native_page<R: Runtime>(
    app: &AppHandle<R>,
    window: &WebviewWindow<R>,
    page: Page,
    last: bool,
) -> bool {
    let (answer, answered) = tokio::sync::oneshot::channel();
    app.dialog()
        .message(page.text)
        .title(page.title)
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            if last { "Approve" } else { "Next" }.into(),
            "Cancel".into(),
        ))
        .parent(window)
        .show(move |approved| {
            let _ = answer.send(approved);
        });
    answered.await.unwrap_or(false)
}

async fn flow<R: Runtime>(
    app: &AppHandle<R>,
    window: &WebviewWindow<R>,
    name: &str,
    action: Action,
    environment: Option<&str>,
    skill: bool,
) -> Result<Outcome, String> {
    let mut client = connect(app.package_info().version.to_string()).await?;
    let target = if skill {
        // A skill an agent installed: previewed from its folder, and only to approve it.
        if action != Action::Approve {
            return Err(
                "a skill is approved as installed: there is nothing to install or update".into(),
            );
        }
        Target::Skill(name.to_string())
    } else {
        resolve_target(&mut client, action, name).await?
    };
    let (id, preview) = match target {
        Target::Skill(folder) => {
            let preview = ask::<PluginsInspectFolder>(
                &mut client,
                inspect_skill_params(&folder),
                FETCH_TIMEOUT,
            )
            .await?;
            (folder, preview)
        }
        Target::Marketplace(id) => {
            let preview =
                ask::<PluginsInspect>(&mut client, inspect_params(&id), FETCH_TIMEOUT).await?;
            (id, preview)
        }
        // The daemon reads the folder itself and shows its own hash and digest, the ones the
        // challenge below is bound to.
        Target::Folder(folder) => {
            let preview = ask::<PluginsInspectFolder>(
                &mut client,
                inspect_folder_params(&folder),
                FETCH_TIMEOUT,
            )
            .await?;
            (folder, preview)
        }
    };
    if preview.id != id {
        return Err(format!(
            "the daemon previewed {} instead of {id}",
            preview.id
        ));
    }
    check_preview(action, &preview)?;
    let pages = dialog_pages(action, &preview)?;
    if !confirm_pages(&pages, |page, last| {
        native_page(app, window, page.clone(), last)
    })
    .await
    {
        return Ok(Outcome {
            cancelled: true,
            reason: Some("cancelled: nothing was installed or recorded".into()),
            ..Outcome::default()
        });
    }
    let (plugin, installed) = match action {
        Action::Install => {
            let done = ask::<PluginsInstall>(
                &mut client,
                install_params(&preview, environment),
                FETCH_TIMEOUT,
            )
            .await?;
            (done.name, true)
        }
        Action::Update => {
            let done =
                ask::<PluginsUpdate>(&mut client, update_params(&preview), FETCH_TIMEOUT).await?;
            (done.name, done.replaced)
        }
        Action::Approve => (preview.id.clone(), false),
    };
    let challenge = ask::<PluginsApprovalChallenge>(
        &mut client,
        challenge_params(&plugin, &preview),
        QUICK_TIMEOUT,
    )
    .await;
    let answer = match challenge {
        Ok(challenge) => {
            ask::<PluginsApprove>(
                &mut client,
                approve_params(&plugin, &preview, &challenge.challenge),
                APPROVE_TIMEOUT,
            )
            .await
        }
        Err(reason) => Err(reason),
    };
    Ok(match answer {
        Ok(result) => Outcome {
            approved: result.approved,
            kind: result.kind,
            reason: result.reason,
            cancelled: false,
            installed,
        },
        Err(reason) => Outcome {
            reason: Some(reason),
            installed,
            ..Outcome::default()
        },
    })
}

/// Approves a plugin after the user confirms it in a native dialog. The webview names the plugin
/// and the action; the challenge, the dialog and the approval never pass through it.
#[tauri::command]
// Tauri hands each argument from the webview to its own parameter.
#[allow(clippy::too_many_arguments)]
pub async fn plugin_approve<R: Runtime>(
    window: WebviewWindow<R>,
    app: AppHandle<R>,
    guard: tauri::State<'_, Guard>,
    name: String,
    action: Action,
    environment: Option<String>,
    kind: Option<String>,
    daemon: String,
) -> Result<Outcome, String> {
    if !own_window(window.label()) {
        return Err("plugins are approved only from the app's own windows".into());
    }
    if let Some(variable) = &guard.refused {
        return Ok(Outcome::refused(format!(
            "{variable} is set in this app's environment, which could change what the app loads: \
             start Imperium without it. Nothing was sent."
        )));
    }
    let name = plain(&name, "the plugin name")?;
    let environment = environment
        .map(|environment| plain(&environment, "the environment"))
        .transpose()?;
    let skill = match kind.as_deref() {
        None | Some("plugin") => false,
        Some("skill") => true,
        Some(_) => return Err("kind must be plugin or skill".into()),
    };
    if let Err(reason) = crate::runtime_call::attached_daemon_is_local(&window, &daemon) {
        return Ok(Outcome::refused(reason));
    }
    flow(&app, &window, &name, action, environment.as_deref(), skill).await
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use imperium_protocol::PROTOCOL_VERSION;
    use imperium_protocol::methods::{PluginHookRun, PluginInstalled, PluginServerRun};

    use super::*;

    fn preview() -> PluginPreview {
        PluginPreview {
            id: "p@m".into(),
            name: "p".into(),
            marketplace: "m".into(),
            marketplace_source: "https://example.test/m.git".into(),
            marketplace_commit: Some("a".repeat(40)),
            source_kind: "github".into(),
            source: "owner/p".into(),
            commit: Some("b".repeat(40)),
            description: "Does nothing, honestly.".into(),
            version: Some("1.0.0".into()),
            author: None,
            homepage: None,
            license: None,
            hooks: vec![PluginHookRun {
                event: "PreToolUse".into(),
                matcher: "Bash".into(),
                command: "/plugins/p/hooks/check.sh --strict".into(),
                url: None,
                launcher: false,
            }],
            servers: vec![PluginServerRun {
                name: "p_search".into(),
                transport: "stdio".into(),
                command: Some("npx".into()),
                args: vec!["-y".into(), "search-server@latest".into()],
                env_names: vec!["API_KEY".into()],
                url: None,
                header_names: vec![],
                variables: vec!["REGION".into()],
                launcher: true,
            }],
            launcher: true,
            skills: vec![],
            commands: vec![],
            agents: vec![],
            commands_with_shell: vec![],
            harnesses: vec![],
            sha256: "c".repeat(64),
            runs_digest: "d".repeat(64),
            installed: None,
            notes: vec![],
        }
    }

    fn installed(same_content: bool) -> Option<PluginInstalled> {
        Some(PluginInstalled {
            path: "/config/plugins/p".into(),
            recorded_sha256: None,
            same_content,
        })
    }

    #[test]
    fn only_the_apps_own_windows_may_call() {
        assert!(own_window("main"));
        assert!(own_window("panel-agents"));
        assert!(!own_window("panel-"));
        assert!(!own_window("mod-frame"));
        assert!(!own_window("main2"));
        assert!(!own_window(""));
    }

    #[test]
    fn a_tcp_only_endpoint_is_refused() {
        let mut endpoint = DaemonEndpoint {
            url: "ws://127.0.0.1:52011/rpc".into(),
            token: "t".into(),
            pid: 1,
            protocol: PROTOCOL_VERSION,
            socket: None,
        };
        let error = local_socket(&endpoint).unwrap_err();
        assert!(error.contains("never over loopback TCP"), "{error}");
        endpoint.socket = Some(String::new());
        assert!(local_socket(&endpoint).is_err());
        endpoint.socket = Some("/run/user/1000/imperium/core.sock".into());
        assert_eq!(
            local_socket(&endpoint).unwrap(),
            "/run/user/1000/imperium/core.sock"
        );
    }

    #[test]
    fn the_requests_carry_the_previewed_hash_and_digest() {
        let preview = preview();
        let install = install_params(&preview, Some("work"));
        assert_eq!(install.id, "p@m");
        assert_eq!(install.sha256, preview.sha256);
        assert_eq!(install.environment.as_deref(), Some("work"));
        assert!(
            install.approve.is_none(),
            "an install never asks to approve"
        );
        let update = update_params(&preview);
        assert_eq!(
            (update.name.as_str(), update.sha256.as_str()),
            ("p@m", preview.sha256.as_str())
        );
        let challenge = challenge_params("p", &preview);
        assert_eq!(challenge.name, "p");
        assert_eq!(challenge.sha256, preview.sha256);
        assert_eq!(challenge.runs_digest, preview.runs_digest);
        let approve = approve_params("p", &preview, "token");
        assert_eq!(approve.challenge, "token");
        assert_eq!(approve.sha256, preview.sha256);
        assert_eq!(approve.runs_digest, preview.runs_digest);
        assert_eq!(inspect_params("p@m").revision, None);
    }

    #[test]
    fn what_each_action_may_approve() {
        let mut found = preview();
        assert!(check_preview(Action::Install, &found).is_ok());
        assert!(check_preview(Action::Update, &found).is_err());
        assert!(check_preview(Action::Approve, &found).is_err());
        found.installed = installed(true);
        assert!(check_preview(Action::Approve, &found).is_ok());
        assert!(check_preview(Action::Install, &found).is_err());
        assert!(check_preview(Action::Update, &found).is_err());
        found.installed = installed(false);
        assert!(check_preview(Action::Update, &found).is_ok());
        let error = check_preview(Action::Approve, &found).unwrap_err();
        assert!(error.contains("update it first"), "{error}");
        // A plugin with no hook or server has nothing to approve.
        found.hooks.clear();
        found.servers.clear();
        assert!(check_preview(Action::Update, &found).is_err());
    }

    fn listed(name: &str, folder: &str, id: Option<&str>) -> InstalledPlugin {
        InstalledPlugin {
            name: name.into(),
            folder: folder.into(),
            id: id.map(str::to_string),
            origin: None,
            source: None,
            commit: None,
            approval: None,
            enabled: true,
            decided_by: "default".into(),
            withheld: true,
            reason: None,
            hooks: 1,
            servers: vec![],
            harnesses: vec![],
            required_secrets: vec![],
            missing_secrets: vec![],
            team: None,
        }
    }

    #[test]
    fn a_folder_without_an_id_is_approved_by_its_folder_name() {
        let plugins = [
            listed("fmt", "/config/plugins/fmt", Some("fmt@official")),
            listed("tools", "/config/plugins/my-tools", None),
        ];
        let folder = Target::Folder("my-tools".into());
        assert_eq!(
            pick_target(Action::Approve, &plugins, "my-tools"),
            Ok(folder.clone())
        );
        // The plugin's name finds the same folder.
        assert_eq!(pick_target(Action::Approve, &plugins, "tools"), Ok(folder));
        // A listed plugin with an id is previewed from its marketplace, by folder or id.
        let market = Target::Marketplace("fmt@official".into());
        assert_eq!(
            pick_target(Action::Approve, &plugins, "fmt"),
            Ok(market.clone())
        );
        assert_eq!(
            pick_target(Action::Update, &plugins, "fmt@official"),
            Ok(market)
        );
        // A folder that did not come from a marketplace has nothing to update, and an unknown
        // name is refused.
        let error = pick_target(Action::Update, &plugins, "my-tools").unwrap_err();
        assert!(error.contains("nothing to update"), "{error}");
        assert!(pick_target(Action::Approve, &plugins, "missing").is_err());
        // A name that fits two plugins (one's folder, the other's name) is refused.
        let clash = [
            listed("b", "/config/plugins/a", Some("b@official")),
            listed("a", "/config/plugins/b", None),
        ];
        let error = pick_target(Action::Approve, &clash, "a").unwrap_err();
        assert!(error.contains("more than one"), "{error}");
        // An id that is not listed is the daemon's to refuse.
        assert_eq!(
            pick_target(Action::Approve, &plugins, "other@official"),
            Ok(Target::Marketplace("other@official".into()))
        );
    }

    #[test]
    fn a_folder_preview_is_approved_as_installed_and_the_requests_carry_its_hash() {
        let mut found = preview();
        found.id = "my-tools".into();
        found.source_kind = "folder".into();
        found.marketplace = String::new();
        found.installed = installed(true);
        assert!(check_preview(Action::Approve, &found).is_ok());
        assert_eq!(inspect_folder_params("my-tools").name, "my-tools");
        let challenge = challenge_params("my-tools", &found);
        assert_eq!(challenge.sha256, found.sha256);
        assert_eq!(challenge.runs_digest, found.runs_digest);
        assert!(shown(Action::Approve, &found).contains("Approve my-tools?"));
    }

    /// Every page's text, joined.
    fn shown(action: Action, preview: &PluginPreview) -> String {
        dialog_pages(action, preview)
            .unwrap()
            .iter()
            .map(|page| page.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_dialog_shows_the_id_the_commands_the_flags_and_the_hash() {
        let preview = preview();
        let text = shown(Action::Install, &preview);
        for wanted in [
            "Install and approve p@m?",
            "/plugins/p/hooks/check.sh --strict",
            "PreToolUse [Bash]",
            "npx -y search-server@latest",
            "(LAUNCHER)",
            "FLAGGED",
            &"c".repeat(64),
            "github owner/p",
        ] {
            assert!(text.contains(wanted), "missing {wanted:?} in:\n{text}");
        }
        // The server's variable names are listed, with headers and `${VAR}` references.
        assert!(
            text.contains("uses environment: API_KEY; variables: REGION"),
            "{text}"
        );
        // What the plugin says about itself is not shown beside what it runs.
        assert!(!text.contains("Does nothing"));
        let pages = dialog_pages(Action::Install, &preview).unwrap();
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].title, "Approve plugin");
    }

    #[test]
    fn the_dialog_writes_out_characters_that_could_disguise_a_command() {
        let mut preview = preview();
        preview.hooks[0].command = "echo hi\nApprove q@m?\u{202e}evil".into();
        let text = shown(Action::Approve, &preview);
        assert!(
            text.contains("echo hi\\nApprove q@m?\\u{202e}evil"),
            "{text}"
        );
        assert_eq!(text.matches("Approve q@m?").count(), 1);
        assert!(!text.contains('\u{202e}'));
    }

    #[test]
    fn server_variables_are_listed_and_written_out_like_other_text() {
        let mut preview = preview();
        preview.servers[0].header_names = vec!["X-Key\nApprove q@m?".into()];
        preview.servers[0].variables = vec!["A\u{202e}B".into()];
        let text = shown(Action::Install, &preview);
        assert!(
            text.contains(
                r"uses environment: API_KEY; headers: X-Key\nApprove q@m?; variables: A\u{202e}B"
            ),
            "{text}"
        );
        assert!(!text.contains('\u{202e}'));
        assert_eq!(text.matches("Approve q@m?").count(), 1);
    }

    #[test]
    fn a_long_line_is_wrapped_and_marked_and_loses_nothing() {
        let line = format!("run-{}", "x".repeat(250));
        let lines = wrap(&line);
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().all(|line| line.chars().count() <= WRAP));
        assert!(!lines[0].starts_with(CONTINUED));
        assert!(lines[1..].iter().all(|line| line.starts_with(CONTINUED)));
        let joined: String = lines
            .iter()
            .enumerate()
            .map(|(index, line)| {
                if index == 0 {
                    line.as_str()
                } else {
                    &line[CONTINUED.len()..]
                }
            })
            .collect();
        assert_eq!(joined, line);
        assert_eq!(wrap("short"), ["short"]);
    }

    #[test]
    fn a_written_out_escape_is_never_split_by_a_wrap() {
        let line = format!(r"{}\u{{202e}}tail", "a".repeat(WRAP - 3));
        let lines = wrap(&line);
        assert_eq!(lines[0], "a".repeat(WRAP - 3));
        assert_eq!(lines[1], format!(r"{CONTINUED}\u{{202e}}tail"));
        let line = format!(r"{}\nrest", "b".repeat(WRAP - 1));
        assert_eq!(wrap(&line)[1], format!(r"{CONTINUED}\nrest"));
        // Through the dialog: a command whose escape straddles the break stays escaped.
        let mut preview = preview();
        preview.hooks[0].command = format!("{}\u{202e}end", "c".repeat(80));
        let text = shown(Action::Approve, &preview);
        assert!(!text.contains('\u{202e}'));
        assert!(text.contains(r"\u{202e}"), "{text}");
        assert!(text.lines().all(|line| line.chars().count() <= WRAP));
    }

    #[test]
    fn text_that_only_looks_like_an_escape_is_wrapped_like_any_other() {
        // `\u{` and 3,000 characters before any `}` is not an escape `show` made.
        let line = format!(r"\u{{{}}}", "x".repeat(3000));
        let lines = wrap(&line);
        assert!(lines.len() > 30);
        assert!(lines.iter().all(|line| line.chars().count() <= WRAP));
        // Neither are too many digits, a missing brace, or a non-hex digit.
        for fake in [r"\u{1234567}", r"\u{12", r"\u{zz}", r"\u{}", r"\q"] {
            assert_eq!(escape_len(fake), 1, "{fake}");
        }
        for real in [
            r"\\",
            r"\n",
            r"\r",
            r"\t",
            r"\u{202e}",
            r"\u{1f600}",
            r"\u{a}",
        ] {
            assert_eq!(escape_len(real), real.len(), "{real}");
        }
        // Through the dialog.
        let mut preview = preview();
        preview.hooks[0].command = format!(r"\u{{{}}}", "y".repeat(3000));
        let pages = dialog_pages(Action::Approve, &preview);
        let text = match pages {
            Ok(pages) => pages
                .iter()
                .map(|page| page.text.clone())
                .collect::<Vec<_>>()
                .join("\n"),
            Err(error) => error,
        };
        assert!(
            text.lines().all(|line| line.chars().count() <= WRAP),
            "{text}"
        );
    }

    #[test]
    fn a_literal_backslash_is_doubled_so_it_differs_from_an_escaped_character() {
        assert_eq!(show(r"\u{202e}"), r"\\u{202e}");
        assert_eq!(show("\u{202e}"), r"\u{202e}");
        assert_eq!(show("a\\nb"), r"a\\nb");
        assert_eq!(show("a\nb"), r"a\nb");
        let mut preview = preview();
        preview.hooks[0].command = r"echo \u{202e}".into();
        assert!(shown(Action::Approve, &preview).contains(r"echo \\u{202e}"));
    }

    #[test]
    fn a_doubled_backslash_is_never_split_by_a_wrap() {
        let line = format!(r"{}\\tail", "a".repeat(WRAP - 1));
        let lines = wrap(&line);
        assert_eq!(lines[0], "a".repeat(WRAP - 1));
        assert_eq!(lines[1], format!(r"{CONTINUED}\\tail"));
    }

    fn many_hooks(count: usize) -> PluginPreview {
        let mut preview = preview();
        let hook = preview.hooks[0].clone();
        preview.hooks = vec![hook; count];
        preview
    }

    #[test]
    fn a_long_summary_is_split_into_numbered_pages_each_with_the_id_and_hash() {
        let preview = many_hooks(90);
        let pages = dialog_pages(Action::Update, &preview).unwrap();
        assert!(pages.len() > 1);
        let count = pages.len();
        for (index, page) in pages.iter().enumerate() {
            assert_eq!(
                page.title,
                format!("Approve plugin - page {} of {count}", index + 1)
            );
            assert!(page.text.lines().count() <= PAGE_LINES, "{}", page.text);
            assert!(
                page.text.starts_with("Update and approve p@m?\n"),
                "{}",
                page.text
            );
            assert!(page.text.contains(&"c".repeat(64)));
        }
        // Every hook is on some page, and none twice.
        let hooks: usize = pages
            .iter()
            .map(|page| page.text.matches("PreToolUse [Bash]").count())
            .sum();
        assert_eq!(hooks, 90);
    }

    #[test]
    fn wrapped_lines_count_toward_the_page_height() {
        let mut preview = many_hooks(30);
        preview.hooks[0].command = format!("run-{}", "x".repeat(WRAP * 6));
        let pages = dialog_pages(Action::Approve, &preview).unwrap();
        assert!(pages.len() > 1, "wrapping alone pushes it past one page");
        assert!(
            pages
                .iter()
                .all(|page| page.text.lines().count() <= PAGE_LINES)
        );
    }

    #[test]
    fn a_summary_over_ten_pages_is_refused_with_a_pointer() {
        let error = dialog_pages(Action::Approve, &many_hooks(400)).unwrap_err();
        assert!(
            error.contains("pages") && error.contains("imperium plugin inspect p@m"),
            "{error}"
        );
        // Ten pages still show.
        assert!(dialog_pages(Action::Approve, &many_hooks(250)).is_ok());
    }

    #[test]
    fn the_pages_are_shown_in_turn_and_cancel_stops_at_once() {
        let pages = dialog_pages(Action::Approve, &many_hooks(90)).unwrap();
        assert!(pages.len() >= 3);
        let mut seen = Vec::new();
        let accepted = tauri::async_runtime::block_on(confirm_pages(&pages, |page, last| {
            seen.push((page.title.clone(), last));
            std::future::ready(true)
        }));
        assert!(accepted);
        assert_eq!(seen.len(), pages.len());
        assert!(seen.iter().take(pages.len() - 1).all(|(_, last)| !last));
        assert!(seen.last().unwrap().1, "only the last page offers Approve");

        // Cancel on page 2: nothing after it is shown, and the answer is no.
        let mut shown_pages = 0;
        let accepted = tauri::async_runtime::block_on(confirm_pages(&pages, |_, _| {
            shown_pages += 1;
            std::future::ready(shown_pages < 2)
        }));
        assert!(!accepted);
        assert_eq!(shown_pages, 2);
    }

    #[test]
    fn a_loader_override_in_the_apps_environment_refuses_with_its_name() {
        assert!(Guard::from_names(["PATH", "HOME"]).refused.is_none());
        assert_eq!(
            Guard::from_names(["PATH", "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS"])
                .refused
                .as_deref(),
            Some("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS")
        );
        let refused = Outcome::refused("LD_PRELOAD is set");
        assert!(!refused.approved);
        assert!(refused.reason.unwrap().contains("LD_PRELOAD"));
    }

    #[test]
    fn names_are_plain_text() {
        assert_eq!(plain("  p@m ", "x").unwrap(), "p@m");
        assert!(plain("", "x").is_err());
        assert!(plain("a\nb", "x").is_err());
        assert!(plain(&"a".repeat(MAX_TEXT + 1), "x").is_err());
    }

    /// The names in `generate_handler![...]` of `main.rs`.
    fn handler_commands() -> BTreeSet<String> {
        let main = include_str!("main.rs");
        let start = main.find("generate_handler![").unwrap() + "generate_handler![".len();
        let list = &main[start..start + main[start..].find(']').unwrap()];
        list.split(',')
            .map(|entry| entry.trim().rsplit("::").next().unwrap().to_string())
            .filter(|entry| !entry.is_empty())
            .collect()
    }

    #[test]
    fn every_command_is_listed_for_the_access_control_list_and_allowed_to_the_apps_windows() {
        let handlers = handler_commands();
        assert!(handlers.contains("plugin_approve"));

        let build = include_str!("../build.rs");
        let start = build.find(".commands(&[").unwrap() + ".commands(&[".len();
        let listed: BTreeSet<String> = build[start..start + build[start..].find(']').unwrap()]
            .split(',')
            .map(|entry| entry.trim().trim_matches('"').to_string())
            .filter(|entry| !entry.is_empty())
            .collect();
        assert_eq!(
            listed, handlers,
            "build.rs lists the commands main.rs registers"
        );

        let capability: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/default.json")).unwrap();
        let allowed: BTreeSet<String> = capability["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|permission| permission.as_str()?.strip_prefix("allow-"))
            .filter(|permission| !permission.contains(':'))
            .map(|permission| permission.replace('-', "_"))
            .collect();
        assert_eq!(
            allowed, handlers,
            "the capability allows every registered command"
        );
    }

    #[test]
    fn no_capability_reaches_plugin_approve_from_another_window_or_a_remote_page() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
        let mut seen = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            seen += 1;
            let capability: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let grants = capability["permissions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|permission| {
                    permission
                        .as_str()
                        .is_some_and(|name| name == "allow-plugin-approve")
                });
            if grants {
                let windows: Vec<&str> = capability["windows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|window| window.as_str())
                    .collect();
                assert_eq!(windows, ["main", "panel-*"], "{}", path.display());
                assert!(capability.get("remote").is_none(), "{}", path.display());
                assert!(capability.get("webviews").is_none(), "{}", path.display());
            }
        }
        assert!(seen > 0);
    }

    #[test]
    fn the_webview_never_names_the_approval_methods() {
        fn scan(dir: &Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    scan(&path, found);
                } else if let Ok(text) = std::fs::read_to_string(&path) {
                    for method in [
                        "plugins.approve",
                        "plugins.approval_challenge",
                        "approval_challenge",
                        "PluginsApprove",
                        // Turning auto-merge on is asked for by the app's own process only; the
                        // webview may ask for it to be turned off (`pull_requests.set_auto_merge`).
                        "auto_merge_challenge",
                        "PullRequestsAutoMergeChallenge",
                    ] {
                        if text.contains(method) {
                            found.push(format!("{} names {method}", path.display()));
                        }
                    }
                }
            }
        }
        let mut found = Vec::new();
        scan(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../src"),
            &mut found,
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_withheld_folder_that_runs_no_code_is_approved_and_a_skill_carries_its_kind() {
        let mut found = preview();
        found.id = "from-url".into();
        found.source_kind = "folder".into();
        found.hooks.clear();
        found.servers.clear();
        found.launcher = false;
        found.agents = vec!["helper".into()];
        found.skills = vec!["style".into()];
        found.installed = installed(true);
        // A folder with only agents, skills and commands is approved as installed, never installed
        // or updated by this command, and the dialog says what it adds.
        assert!(check_preview(Action::Approve, &found).is_ok());
        assert!(check_preview(Action::Update, &found).is_err());
        let text = shown(Action::Approve, &found);
        assert!(text.contains("Agents (1): helper"), "{text}");
        assert!(text.contains("It runs no hook or server."), "{text}");
        assert_eq!(challenge_params("from-url", &found).kind, None);
        // A skill's preview names its kind, so the challenge and approval carry it.
        found.source_kind = "skill".into();
        assert!(check_preview(Action::Approve, &found).is_ok());
        assert_eq!(
            challenge_params("from-url", &found).kind.as_deref(),
            Some("skill")
        );
        assert_eq!(
            approve_params("from-url", &found, "c").kind.as_deref(),
            Some("skill")
        );
        assert_eq!(inspect_skill_params("notes").kind.as_deref(), Some("skill"));
        let pages = dialog_pages(Action::Approve, &found).unwrap();
        assert_eq!(pages[0].title, "Approve skill");
        // A marketplace plugin with no code has nothing to approve.
        found.source_kind = "github".into();
        assert!(check_preview(Action::Approve, &found).is_err());
    }
}

#[cfg(test)]
mod agent_target_tests {
    use super::*;

    #[test]
    fn an_agents_marketplace_plugin_is_approved_from_its_folder() {
        let mut plugin = InstalledPlugin {
            name: "y".into(),
            folder: "/config/plugins/y".into(),
            id: Some("y@fixture".into()),
            origin: Some("agent".into()),
            source: None,
            commit: None,
            approval: None,
            enabled: true,
            decided_by: "default".into(),
            withheld: true,
            reason: None,
            hooks: 0,
            servers: vec![],
            harnesses: vec![],
            required_secrets: vec![],
            missing_secrets: vec![],
            team: None,
        };
        let plugins = [plugin.clone()];
        assert_eq!(
            pick_target(Action::Approve, &plugins, "y@fixture"),
            Ok(Target::Folder("y".into()))
        );
        // An update still reads the marketplace.
        assert_eq!(
            pick_target(Action::Update, &plugins, "y@fixture"),
            Ok(Target::Marketplace("y@fixture".into()))
        );
        // One the user installed from a marketplace is approved from the marketplace's preview.
        plugin.origin = Some("marketplace".into());
        assert_eq!(
            pick_target(Action::Approve, &[plugin], "y@fixture"),
            Ok(Target::Marketplace("y@fixture".into()))
        );
    }
}
