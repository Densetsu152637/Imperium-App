//! `imperium models local|folders|use|test` and `imperium runtime install|update|status|use`.
//! Nothing is downloaded without the user's yes: `install` and `update` show the size and
//! source and ask first (or take `--yes`), and refuse while local models are off.

use imperium_local::caller::Verdict;
use std::path::Path;

use anyhow::Context;
use imperium_config::Paths;
use imperium_local::hardware::probe;
use imperium_local::runtime::{GITHUB_API, fetch_latest, fetch_release, llama_cpp_ref};
use imperium_local::runtime_release::{SOURCE, plan, update_packs};
use imperium_protocol::methods::{
    LocalModelList, LocalModelListParams, LocalModelListResult, MODEL_TUNE_PROGRESS,
    ModelFolderAdd, ModelFolderParams, ModelFolderRemove, ModelRescan, ModelRescanParams,
    ModelTest, ModelTestParams, ModelTune, ModelTuneCancel, ModelTuneCancelParams, ModelTuneParams,
    ModelTuneStatus, ModelTuneStatusParams, ModelUse, ModelUseParams, RUNTIME_INSTALL_PROGRESS,
    RuntimeCheckUpdate, RuntimeCheckUpdateParams, RuntimeDownloadOffer, RuntimeInstall,
    RuntimeInstallJob, RuntimeInstallParams, RuntimeSetServer, RuntimeSetServerParams,
    RuntimeStatus, RuntimeStatusParams, RuntimeStatusResult, RuntimeUpdate, RuntimeUpdateCheck,
    RuntimeUpdateParams, TuneRun,
};

use crate::rpc::{block_on, connect};

/// `path` made absolute against the current folder, as the daemon needs.
fn absolute(path: &Path) -> anyhow::Result<String> {
    let path = std::path::absolute(path)
        .with_context(|| format!("could not resolve {}", path.display()))?;
    Ok(path.display().to_string())
}

fn print_folders(listing: &LocalModelListResult) {
    if listing.configured_folders.is_empty() {
        println!("No model folders. Add one with `imperium models folders add <path>`.");
    }
    for folder in &listing.configured_folders {
        println!("{folder}");
    }
    for folder in &listing.folders {
        if !listing.configured_folders.contains(folder) {
            println!("{folder}  (download folder)");
        }
    }
    println!(
        "{} model{} found.",
        listing.models.len(),
        if listing.models.len() == 1 { "" } else { "s" }
    );
}

pub fn folders() -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let listing = client
            .call::<LocalModelList>(LocalModelListParams {})
            .await?;
        print_folders(&listing);
        Ok(())
    })
}

pub fn add_folder(path: &Path) -> anyhow::Result<()> {
    let path = absolute(path)?;
    block_on(async {
        let (mut client, _) = connect().await?;
        let listing = client
            .call::<ModelFolderAdd>(ModelFolderParams { path })
            .await?;
        print_folders(&listing);
        Ok(())
    })
}

pub fn rescan() -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let result = client.call::<ModelRescan>(ModelRescanParams {}).await?;
        print_folders(&result.listing);
        for id in &result.added {
            println!("new: {id}");
        }
        for id in &result.removed {
            println!("gone: {id}");
        }
        print_local_off_note(&result.listing);
        Ok(())
    })
}

/// What `imperium models` says while `models.local.enabled` is off.
const LOCAL_OFF_NOTE: &str = "Local models are off by default, so none of these is used until you \
turn them on: `imperium config set models.local.enabled true` (or Settings -> Local models in \
the app). Each model also has its own switch (\"Use this model\").";

/// Says that local models are off (the default) and how to turn them on.
fn print_local_off_note(listing: &LocalModelListResult) {
    if !listing.local_enabled {
        println!("\n{LOCAL_OFF_NOTE}");
    }
}

pub fn remove_folder(path: &Path) -> anyhow::Result<()> {
    let path = absolute(path)?;
    block_on(async {
        let (mut client, _) = connect().await?;
        let listing = client
            .call::<ModelFolderRemove>(ModelFolderParams { path })
            .await?;
        print_folders(&listing);
        Ok(())
    })
}

pub fn use_model(model: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let used = client.call::<ModelUse>(ModelUseParams { model }).await?;
        println!("New sessions now use {}.", used.default);
        Ok(())
    })
}

pub fn test_model(model: String, prompt: Option<String>) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        println!("Testing {model} (loading it first if needed)…");
        let result = client
            .call::<ModelTest>(ModelTestParams { model, prompt })
            .await?;
        if !result.ok {
            anyhow::bail!(
                "{} failed: {}",
                result.model,
                result.message.as_deref().unwrap_or("no reason given")
            );
        }
        println!("{}", result.reply);
        println!(
            "\n{}: {} tokens in {:.1} s{} (waited {:.1} s to load)",
            result.model,
            result.completion_tokens,
            result.seconds,
            result
                .tokens_per_s
                .map_or_else(String::new, |rate| format!(", {rate:.1} tok/s")),
            result.load_seconds
        );
        Ok(())
    })
}

/// `imperium models tune`: starts the search and follows it; Ctrl+C cancels it.
pub fn tune(model: String, minutes: Option<u32>) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let started = client
            .call::<ModelTune>(ModelTuneParams {
                model,
                time_limit_min: minutes,
            })
            .await?;
        println!(
            "{}: tuning {}. This loads it many times. Ctrl+C cancels.",
            started.run_id, started.model
        );
        let followed = tokio::select! {
            ended = follow_tuning(&mut client, &started.run_id) => Some(ended),
            _ = tokio::signal::ctrl_c() => None,
        };
        let Some(ended) = followed else {
            let (mut other, _) = connect().await?;
            other
                .call::<ModelTuneCancel>(ModelTuneCancelParams {
                    run_id: started.run_id,
                })
                .await?;
            anyhow::bail!("tuning was cancelled");
        };
        let ended = ended?;
        if let Some(message) = &ended.message {
            println!("{message}");
        }
        anyhow::ensure!(ended.state == "done", "tuning {}", ended.state);
        let status = client
            .call::<ModelTuneStatus>(ModelTuneStatusParams {})
            .await?;
        if let Some(tuned) = status.models.iter().find(|t| t.model == ended.model) {
            println!("{}", tuned_line(tuned.gain_percent));
        }
        if !status.in_use {
            println!("Tuned profiles are off (models.local.tuned_profiles).");
        }
        Ok(())
    })
}

async fn follow_tuning(
    client: &mut imperium_client::Client,
    run_id: &str,
) -> anyhow::Result<TuneRun> {
    let mut last_step = None;
    loop {
        let notification = client.next_notification().await?;
        if notification.method != MODEL_TUNE_PROGRESS {
            continue;
        }
        let run: TuneRun = serde_json::from_value(notification.params)
            .context("could not read tuning progress")?;
        if run.run_id != run_id {
            continue;
        }
        if run.state != "running" {
            return Ok(run);
        }
        if run.step != last_step {
            if let Some(step) = &run.step {
                println!("  ... {step}");
            }
            last_step = run.step;
        }
    }
}

fn tuned_line(gain_percent: Option<f64>) -> String {
    match gain_percent {
        Some(gain) if gain >= 1.0 => format!("Tuned: {gain:.0}% faster than untuned."),
        Some(_) => "Tuned: no faster than untuned.".into(),
        None => "Tuned.".into(),
    }
}

/// The build of Imperium's llama.cpp by the number the server reports, never the pinned
/// release's label; the latter only names what an install would fetch.
fn pack_label(installed: bool, build: Option<u64>, pinned_ref: &str, pack: &str) -> String {
    let build = match build {
        Some(build) => format!("b{build}"),
        None if installed => "unknown".to_string(),
        None => pinned_ref.to_string(),
    };
    format!("{build} build {pack}")
}

fn print_runtime(status: &RuntimeStatusResult) {
    let source = match status.source.as_str() {
        "custom" => "your llama-server".to_string(),
        "detected" => {
            "llama-server found on this machine, used until a runtime is installed".into()
        }
        _ => pack_label(
            status.installed,
            status.build,
            &status.llama_cpp_ref,
            &status.pack,
        ),
    };
    println!("llama.cpp ({source}): {}", status.server_path);
    if let Some(version) = &status.version {
        println!("{version}");
    }
    for device in &status.devices {
        println!("  {}: {}", device.id, device.description);
    }
    println!("{}", status.summary);
    if let Some(problem) = &status.problem {
        println!("\nProblem: {problem}");
    }
    if !status.installed && !status.candidates.is_empty() {
        println!("\nFound llama-server here; use one with `imperium runtime use <path>`:");
        for candidate in &status.candidates {
            println!("  {candidate}");
        }
    }
    if let Some(check) = &status.update_check {
        print_update_available(check);
    }
    print_offers(&status.offers);
}

/// "update available: bNNNNN" when the last check found a newer llama.cpp.
fn print_update_available(check: &RuntimeUpdateCheck) {
    if !check.available {
        return;
    }
    let latest = check.latest.as_deref().unwrap_or("a newer build");
    match &check.current {
        Some(current) => println!("\nupdate available: {latest} (you have {current})"),
        None => println!("\nupdate available: {latest}"),
    }
    let size = check.bytes.map_or_else(String::new, |bytes| {
        format!(", {:.0} MiB", bytes as f64 / MIB)
    });
    let target = match (check.target.as_str(), &check.target_dir) {
        ("beside", Some(dir)) => format!(" into a new folder beside yours ({dir})"),
        ("machine", Some(dir)) => {
            format!(" machine-wide into {dir} (an administrator prompt follows)")
        }
        _ => String::new(),
    };
    println!(
        "  `imperium runtime update` downloads it from {}{size}{target} after asking; nothing is \
         downloaded until you say yes",
        check.source
    );
}

/// The downloads on offer: what, from where, how big, and the command that approves each.
fn print_offers(offers: &[RuntimeDownloadOffer]) {
    for offer in offers {
        println!("\n{}", offer.message);
        let size = offer.bytes.map_or_else(String::new, |bytes| {
            format!(", {:.0} MiB", bytes as f64 / MIB)
        });
        println!(
            "  from {}{size}; approve with `{}`",
            offer.source, offer.command
        );
    }
}

pub fn runtime_status() -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        // The daily check (cached; none when it is off or local models are off).
        let _ = client
            .call::<RuntimeCheckUpdate>(RuntimeCheckUpdateParams { force: false })
            .await;
        let status = client.call::<RuntimeStatus>(RuntimeStatusParams {}).await?;
        print_runtime(&status);
        Ok(())
    })
}

pub fn runtime_candidates() -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let status = client.call::<RuntimeStatus>(RuntimeStatusParams {}).await?;
        if status.candidates.is_empty() {
            println!("No other llama-server found on this machine.");
        } else {
            println!("Found llama-server (none is run until you adopt it):");
            for candidate in &status.candidates {
                println!("  {candidate}");
            }
            println!(
                "
Adopt one with `imperium runtime use <path>`."
            );
        }
        Ok(())
    })
}

/// `imperium runtime use [<path> | --build <ref>]`. The daemon makes the change, a build's
/// switch included, and only for a process of the user's own on its local socket: this command
/// writes nothing itself, so a refused call changes nothing.
pub fn use_server(path: Option<std::path::PathBuf>, build: Option<String>) -> anyhow::Result<()> {
    refuse_for_agents("choosing the llama-server models start with")?;
    let path = path.as_deref().map(absolute).transpose()?;
    block_on(async {
        let (mut client, _) = connect().await?;
        let status = client
            .call::<RuntimeSetServer>(RuntimeSetServerParams {
                path,
                build: build.clone(),
            })
            .await?;
        if let Some(build) = build {
            println!("Imperium now uses llama.cpp {build}; the build used before it is kept.");
        }
        print_runtime(&status);
        Ok(())
    })
}

const MIB: f64 = 1024.0 * 1024.0;
const GIB: f64 = 1024.0 * MIB;

/// Prints the GPUs and the RAM the daemon sees.
fn print_hardware(hardware: Option<&imperium_protocol::methods::HardwareInfo>) {
    let Some(hardware) = hardware else {
        return;
    };
    for gpu in &hardware.gpus {
        println!(
            "GPU  {} ({}): {:.1} of {:.1} GiB free",
            gpu.name,
            gpu.vendor,
            gpu.vram_free_bytes as f64 / GIB,
            gpu.vram_total_bytes as f64 / GIB
        );
    }
    println!(
        "RAM  {:.1} of {:.1} GiB available, {} cores{}{}",
        hardware.ram_available_bytes as f64 / GIB,
        hardware.ram_total_bytes as f64 / GIB,
        hardware.cpu_cores,
        if hardware.unified_memory {
            ", unified memory"
        } else {
            ""
        },
        if hardware.overridden {
            " (from [hardware] settings)"
        } else {
            ""
        },
    );
}

/// Prints one model row of `imperium models`.
fn print_model(listing: &LocalModelListResult, model: &imperium_protocol::methods::LocalModelRow) {
    let state = model_state(listing, model);
    let default = listing
        .default_model
        .as_deref()
        .is_some_and(|spec| spec == format!("{}:{}", model.runtime, model.id));
    let speed = model
        .tokens_per_s
        .map_or_else(String::new, |rate| format!(", {rate:.1} tok/s"));
    println!(
        "{:<40} {:>8} {:>7.1} GiB  needs {:>6.1} GiB  {}{}",
        format!("{}:{}", model.runtime, model.id),
        model.quantization.as_deref().unwrap_or("?"),
        model.size_bytes as f64 / GIB,
        model.required_bytes as f64 / GIB,
        state,
        speed
    );
    if let Some(alias) = &model.alias {
        println!("    \"{alias}\"");
    }
    if let Some(repo) = &model.repo {
        println!(
            "    {repo}{}{}",
            if model.mmproj.is_some() {
                " · vision"
            } else {
                ""
            },
            if default { " · default" } else { "" }
        );
    }
}

/// How `model` runs here, or why it does not, for its row.
fn model_state(
    listing: &LocalModelListResult,
    model: &imperium_protocol::methods::LocalModelRow,
) -> String {
    let state = if model.loaded {
        let queue = match model.queued {
            0 => String::new(),
            queued => format!(", {queued} waiting"),
        };
        format!(
            "loaded, {}/{} slots busy{queue}",
            model.slots_in_use, model.slots
        )
    } else {
        match model.placement.as_str() {
            "cpu" if model.cpu_lane => "CPU lane (pinned to RAM)".into(),
            "partial" => format!(
                "fits partially ({} GPU layers)",
                model.gpu_layers.unwrap_or(0)
            ),
            "none" => "does not fit".into(),
            placement => format!("fits on {placement}"),
        }
    };
    let state = match &model.problem {
        Some(problem) => format!("cannot run here: {problem}"),
        None => state,
    };
    if !listing.local_enabled {
        format!("off (local models are off); {state}")
    } else if model.own_enabled {
        state
    } else {
        format!("off (switched off); {state}")
    }
}

pub fn list() -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let listing = client
            .call::<LocalModelList>(LocalModelListParams {})
            .await?;
        print_local_off_note(&listing);
        if let Some(notice) = &listing.default_notice {
            println!("{notice}\n");
        }
        if !listing.enabled {
            println!("No model folders yet. Add the folder your models are in:\n");
            println!("  imperium models folders add D:/Models\n");
            println!("or download one with `imperium models pull <owner/name>`.");
            return Ok(());
        }
        print_hardware(listing.hardware.as_ref());
        if let Some(runtime) = &listing.runtime {
            // The listing does not read the server's version, so an installed one gets no
            // build label here (`runtime status` names it).
            let release = if runtime.installed {
                String::new()
            } else {
                format!(" {}", runtime.llama_cpp_ref)
            };
            println!(
                "llama.cpp{release} ({}): {}",
                runtime.pack,
                if runtime.installed {
                    runtime.server_path.clone()
                } else {
                    "no runtime yet; run `imperium runtime install`, or use your own with \
                     `imperium runtime use <path to llama-server>`"
                        .into()
                }
            );
        }
        println!();
        if listing.models.is_empty() {
            println!("No GGUF models in {}", listing.folders.join(", "));
        }
        for model in &listing.models {
            print_model(&listing, model);
        }
        for skipped in &listing.skipped {
            println!("skipped {}: {}", skipped.path, skipped.reason);
        }
        if !listing.models.is_empty() {
            println!(
                "\nMake one the default with `imperium models use <id>`, try it with \
                 `imperium models test <id>`, or pick it with --model."
            );
        }
        Ok(())
    })
}

/// Refuses `what` when this command runs for one of the daemon's agents (it or a process it
/// descends from carries the daemon's spawned mark, [`imperium_local::caller`]): installing,
/// switching or removing a runtime is the user's own call. The daemon refuses the RPCs behind
/// `install`, `update` and `use` to such a caller as well; `vllm setup|remove` run here, so this
/// is their check.
pub fn refuse_for_agents(what: &str) -> anyhow::Result<Verdict> {
    judge_caller(what, "Local models")
}

/// Refuses `what` for an agent's command, and for a command that cannot be told apart from one
/// while a daemon runs, then records who ran it ([`crate::caller_record`]). `in_app` is where the
/// app does the same. Returns who it is, to keep with what the command saves.
///
/// # Errors
/// When the command is refused, or who ran it cannot be recorded: it then does not run.
pub(crate) fn judge_caller(what: &str, in_app: &str) -> anyhow::Result<Verdict> {
    CallerSeen::read().judge(what, in_app)
}

/// Who runs this command, as found before the command does anything: a daemon it starts itself
/// does not change the answer.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CallerSeen {
    verdict: Verdict,
    /// An `sshd` is above the command on Windows.
    ssh: bool,
    /// Looked for only over SSH.
    daemon_running: bool,
}

impl CallerSeen {
    pub(crate) fn read() -> Self {
        let (verdict, ssh) = imperium_local::caller::verdict_and_ssh();
        Self {
            verdict,
            ssh,
            daemon_running: ssh && imperium_local::caller::daemon_running(),
        }
    }

    /// See [`judge_caller`].
    pub(crate) fn judge(self, what: &str, in_app: &str) -> anyhow::Result<Verdict> {
        let data_dir = imperium_config::Paths::from_env()?.data_dir().to_owned();
        let note = judge_at(&data_dir, what, in_app, self)?;
        if let Some(note) = note {
            eprintln!("{note}");
        }
        Ok(self.verdict)
    }
}

/// [`caller_rule`], recorded under `data_dir`: a refusal is recorded too, and nothing that
/// cannot be recorded runs.
fn judge_at(
    data_dir: &std::path::Path,
    what: &str,
    in_app: &str,
    seen: CallerSeen,
) -> anyhow::Result<Option<String>> {
    let rule = caller_rule(what, in_app, seen);
    let written = crate::caller_record::append(data_dir, seen.verdict, what, rule.is_ok());
    let note = rule?;
    written.with_context(|| {
        format!("{what} did not run: who ran it could not be recorded, so nothing was changed")
    })?;
    Ok(note)
}

/// [`judge_caller`] on what was found: the refusal, or the note to print before going on.
fn caller_rule(what: &str, in_app: &str, seen: CallerSeen) -> anyhow::Result<Option<String>> {
    match seen.verdict {
        Verdict::User => Ok(None),
        Verdict::Agent => anyhow::bail!(
            "{what} is the user's own call, and an agent is behind this command: it, or a process \
             above it, carries the daemon's mark, is the daemon or an agent's, or a system service \
             (WMI, the Task Scheduler) started it. Run it from your own terminal, or use {in_app} \
             in the app. Nothing was changed."
        ),
        Verdict::Unknown if seen.ssh && seen.daemon_running => anyhow::bail!(
            "{what} is the user's own call, and this command came through SSH while the \
             background service runs. Run it at this machine's own terminal, or use {in_app} in \
             the app. Nothing was changed."
        ),
        Verdict::Unknown => Ok(Some(format!(
            "note: who runs this command is unknown; nothing shows an agent, so {what} goes on."
        ))),
    }
}

/// Refuses `what` (a download or an install) while local models are off, the same refusal the
/// daemon gives `models.download` and `runtime.install`.
pub fn refuse_while_local_off(
    settings: &imperium_config::Settings,
    what: &str,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        settings.models.local.enabled,
        "{what} is refused while local models are off (the default): turn them on first with `imperium config set models.local.enabled true` or on the desktop app's Local models page"
    );
    Ok(())
}

/// The release to offer: the one the user chose by `tag` (a build or a version tag; a version
/// is read as the build it publishes), else the latest, else the pinned one.
async fn offered_release(
    http: &reqwest::Client,
    tag: Option<&str>,
) -> anyhow::Result<imperium_local::runtime::Release> {
    if let Some(tag) = tag {
        let release = fetch_release(http, GITHUB_API, tag)
            .await
            .with_context(|| format!("could not read llama.cpp release {tag} from GitHub"))?;
        if release.tag_name != tag {
            println!(
                "llama.cpp {tag} publishes its builds as {}",
                release.tag_name
            );
        }
        return Ok(release);
    }
    match fetch_latest(http, GITHUB_API).await {
        Ok(release) => Ok(release),
        Err(error) => {
            println!(
                "could not read llama.cpp's latest release ({error}); offering the pinned {}",
                llama_cpp_ref()
            );
            fetch_release(http, GITHUB_API, llama_cpp_ref())
                .await
                .context("could not read llama.cpp's release from GitHub")
        }
    }
}

/// Says exactly what installing `release` for `packs` downloads (source, build, size and the
/// SHA-256 digest each file is verified against) and where it goes (machine-wide `destination`,
/// after an administrator prompt, or why for this user only), and asks for the yes; false when
/// it was not given. The release shown is the one installed: it is not read again.
fn approve_release(
    release: &imperium_local::runtime::Release,
    packs: &[String],
    destination: &Result<std::path::PathBuf, String>,
    machine_wide_newer: &dyn Fn(&str) -> Option<String>,
    yes: bool,
    rollback: bool,
) -> anyhow::Result<bool> {
    let planned = plan(release, packs, GITHUB_API)
        .with_context(|| format!("llama.cpp {} cannot be installed here", release.tag_name))?;
    println!(
        "llama.cpp {} from {SOURCE}: the {} build, {:.0} MiB to download (tried in order: {})",
        planned.release,
        planned.pack,
        planned.bytes as f64 / MIB,
        packs.join(", ")
    );
    println!("Each file is verified against the SHA-256 the release lists for it:");
    for digest in &planned.digests {
        println!("  {digest}");
    }
    println!(
        "{}",
        where_it_goes(
            &planned.release,
            destination,
            machine_wide_newer(&planned.release).as_deref(),
            rollback
        )
    );
    crate::vllm::confirm("Download and install it?", yes)
}

/// Where installing `release` puts it, for the approval: machine-wide in `destination` (after an
/// administrator prompt), as a rollback of the machine-wide build for every user when that
/// build (`machine_newer`) is newer and the user asked for one (`rollback`), else for this user
/// only and why.
fn where_it_goes(
    release: &str,
    destination: &Result<std::path::PathBuf, String>,
    machine_newer: Option<&str>,
    rollback: bool,
) -> String {
    match (destination, machine_newer) {
        (Err(why), _) => format!("It is installed for you only ({why})"),
        (Ok(dir), Some(newer)) if rollback => format!(
            "It rolls the machine-wide llama.cpp back from {newer} to {release} in {}, for every \
             user of this computer: an administrator prompt follows, naming llama.cpp {release}, \
             that folder and --rollback (declined, it is installed for you only)",
            dir.join(release).display()
        ),
        (Ok(_), Some(newer)) => format!(
            "The machine-wide build {newer} is newer, so it is installed for you only (to roll \
             the machine-wide build back for every user, add --rollback)"
        ),
        (Ok(dir), None) => format!(
            "It goes machine-wide in {}, for every user of this computer: an administrator \
             prompt follows, naming llama.cpp {release} and that folder (declined, it is \
             installed for you only)",
            dir.join(release).display()
        ),
    }
}

/// `imperium runtime install`: shows what would be downloaded and asks here, then the daemon
/// downloads, verifies, installs and switches to it (`runtime.install`, answered only to a
/// process of the user's own on its local socket), so nothing is written by this command itself.
pub fn install_runtime(
    pack: Option<String>,
    yes: bool,
    rollback: bool,
    tag: Option<String>,
) -> anyhow::Result<()> {
    refuse_for_agents("installing the llama.cpp runtime")?;
    let paths = Paths::from_env()?;
    let settings = imperium_config::load(&paths, None, std::env::vars())?.settings()?;
    refuse_while_local_off(&settings, "installing the llama.cpp runtime")?;
    let hardware = probe(&settings.hardware);
    let roots = imperium_local::runtime::Roots::of(&paths);
    let destination = imperium_local::runtime_shared::machine_wide_offer(&roots);
    let machine_wide_newer =
        |release: &str| imperium_local::runtime_shared::machine_wide_newer(&roots, release);
    let packs = match &pack {
        Some(pack) => vec![pack.clone()],
        None => update_packs(&settings.runtime.llamacpp.backend, &hardware),
    };
    block_on(async {
        let http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(30))
            .build()?;
        let release = offered_release(&http, tag.as_deref()).await?;
        if !approve_release(
            &release,
            &packs,
            &destination,
            &machine_wide_newer,
            yes,
            rollback,
        )? {
            println!("Nothing was downloaded.");
            return Ok(());
        }
        let (mut client, _) = connect().await?;
        // Exactly the release that was shown is installed. When the latest has no build that
        // runs here, the pinned release is a different download: it is shown and asked again.
        let mut job = install_in_daemon(
            &mut client,
            &release.tag_name,
            pack.clone(),
            rollback,
            tag.is_some(),
        )
        .await?;
        // A release chosen by tag is not replaced by another one.
        if job.state == "failed" && tag.is_none() && release.tag_name != llama_cpp_ref() {
            println!(
                "llama.cpp {} could not be installed here: {}",
                release.tag_name,
                job.message.as_deref().unwrap_or("no reason given")
            );
            let pinned = fetch_release(&http, GITHUB_API, llama_cpp_ref())
                .await
                .context("could not read llama.cpp's pinned release from GitHub")?;
            if !approve_release(
                &pinned,
                &packs,
                &destination,
                &machine_wide_newer,
                yes,
                rollback,
            )? {
                println!("Nothing more was downloaded.");
                return Ok(());
            }
            job = install_in_daemon(&mut client, &pinned.tag_name, pack, rollback, false).await?;
        }
        if job.state == "failed" {
            anyhow::bail!(
                "could not install {}: {}",
                packs.join(" or "),
                job.message.as_deref().unwrap_or("no reason given")
            );
        }
        println!(
            "installed {} ({}); the build used before it is kept for rollback",
            job.pack,
            job.message.as_deref().unwrap_or("done")
        );
        if let Ok(status) = client.call::<RuntimeStatus>(RuntimeStatusParams {}).await {
            println!();
            print_runtime(&status);
        }
        Ok(())
    })
}

/// Asks the daemon to install `release` (only `pack`, when given) and follows the job to its end.
async fn install_in_daemon(
    client: &mut imperium_client::Client,
    release: &str,
    pack: Option<String>,
    rollback: bool,
    exact: bool,
) -> anyhow::Result<RuntimeInstallJob> {
    let job = client
        .call::<RuntimeInstall>(RuntimeInstallParams {
            release: release.to_string(),
            pack,
            rollback,
            exact,
        })
        .await?;
    follow(client, job).await
}

/// `imperium runtime update`: the daemon looks for the latest release, this shows what it
/// would download and where it would go, asks, and follows the update to its end.
pub fn update_runtime(yes: bool, tag: Option<String>) -> anyhow::Result<()> {
    refuse_for_agents("updating the llama.cpp runtime")?;
    let paths = Paths::from_env()?;
    let settings = imperium_config::load(&paths, None, std::env::vars())?.settings()?;
    refuse_while_local_off(&settings, "updating the llama.cpp runtime")?;
    if let Some(tag) = tag {
        return block_on(update_to_tag(&paths, &settings, &tag, yes));
    }
    block_on(async {
        let (mut client, _) = connect().await?;
        let check = client
            .call::<RuntimeCheckUpdate>(RuntimeCheckUpdateParams { force: true })
            .await?;
        if !check.available {
            println!(
                "{}",
                check
                    .message
                    .as_deref()
                    .unwrap_or("llama.cpp is up to date.")
            );
            return Ok(());
        }
        let latest = check.latest.as_deref().unwrap_or("the latest release");
        let size = check.bytes.map_or_else(String::new, |bytes| {
            format!(", {:.0} MiB", bytes as f64 / MIB)
        });
        println!(
            "llama.cpp {latest} (you have {}) from {}: the {} build{size}, verified against the \
             release's SHA-256 digests",
            check.current.as_deref().unwrap_or("none"),
            check.source,
            check.pack.as_deref().unwrap_or("best"),
        );
        println!("Each file is verified against the SHA-256 the release lists for it:");
        for digest in &check.digests {
            println!("  {digest}");
        }
        match (check.target.as_str(), &check.target_dir) {
            ("machine", Some(dir)) => println!(
                "It goes machine-wide in {dir}, for every user of this computer: an administrator \
                 prompt follows, naming llama.cpp {latest} and that folder (declined, it is \
                 installed for you only); the build in use is kept for rollback"
            ),
            ("beside", Some(dir)) => println!(
                "It goes in a new folder beside yours ({dir}); your folder is left as it is and \
                 Imperium uses the new one once it starts and sees the GPU"
            ),
            (_, Some(dir)) => println!(
                "It goes in {dir}; the build in use is kept for rollback (`imperium runtime use \
                 --build <old>`) and is used until the new one starts and sees the GPU"
            ),
            _ => {}
        }
        if !crate::vllm::confirm("Download and install it?", yes)? {
            println!("Nothing was downloaded.");
            return Ok(());
        }
        let job = client
            .call::<RuntimeUpdate>(RuntimeUpdateParams {
                release: latest.to_string(),
                exact: false,
            })
            .await?;
        follow_job(&mut client, job).await
    })
}

/// `imperium runtime update --tag <release>`: updates to the release the user named (a build
/// such as `b12900` or a version such as `v1.2.0`, which may be older than the build in use),
/// after showing what it downloads and asking, exactly as an install does.
async fn update_to_tag(
    paths: &Paths,
    settings: &imperium_config::Settings,
    tag: &str,
    yes: bool,
) -> anyhow::Result<()> {
    let packs = update_packs(
        &settings.runtime.llamacpp.backend,
        &probe(&settings.hardware),
    );
    let http = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(30))
        .build()?;
    let release = offered_release(&http, Some(tag)).await?;
    let roots = imperium_local::runtime::Roots::of(paths);
    let destination = imperium_local::runtime_shared::machine_wide_offer(&roots);
    let machine_wide_newer =
        |release: &str| imperium_local::runtime_shared::machine_wide_newer(&roots, release);
    if !approve_release(
        &release,
        &packs,
        &destination,
        &machine_wide_newer,
        yes,
        false,
    )? {
        println!("Nothing was downloaded.");
        return Ok(());
    }
    let (mut client, _) = connect().await?;
    let job = client
        .call::<RuntimeUpdate>(RuntimeUpdateParams {
            release: release.tag_name,
            exact: true,
        })
        .await?;
    follow_job(&mut client, job).await
}

/// Prints an installation's progress (whole tens of percents) until it ends; an error when it
/// failed.
async fn follow_job(
    client: &mut imperium_client::Client,
    job: RuntimeInstallJob,
) -> anyhow::Result<()> {
    let job = follow(client, job).await?;
    if job.state == "failed" {
        anyhow::bail!(
            "the update failed: {}",
            job.message.as_deref().unwrap_or("no reason given")
        );
    }
    println!("{}", job.message.as_deref().unwrap_or("done"));
    Ok(())
}

/// Prints an installation's progress (whole tens of percents) until it is `done` or `failed`,
/// and answers the job as it ended.
async fn follow(
    client: &mut imperium_client::Client,
    mut job: RuntimeInstallJob,
) -> anyhow::Result<RuntimeInstallJob> {
    let mut shown = u64::MAX;
    loop {
        let percent = (job.done_bytes * 100)
            .checked_div(job.total_bytes)
            .unwrap_or(0);
        match job.state.as_str() {
            "done" | "failed" => return Ok(job),
            _ if percent / 10 != shown => {
                shown = percent / 10;
                println!("{}: {percent}%", job.pack);
            }
            _ => {}
        }
        job = loop {
            let notification = client.next_notification().await?;
            if notification.method == RUNTIME_INSTALL_PROGRESS {
                break serde_json::from_value(notification.params)
                    .context("could not read the update's progress")?;
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The approval says a rollback rolls the machine-wide build back for every user, and that
    /// an older release without one is installed for this user only.
    #[test]
    fn the_approval_names_a_machine_wide_rollback() {
        let dir: Result<std::path::PathBuf, String> = Ok("machine".into());
        let text = where_it_goes("b100", &dir, Some("b200"), true);
        assert!(text.contains("rolls the machine-wide llama.cpp back from b200 to b100"));
        assert!(text.contains("for every user") && text.contains("--rollback"));
        let text = where_it_goes("b100", &dir, Some("b200"), false);
        assert!(text.contains("b200 is newer, so it is installed for you only"));
        let text = where_it_goes("b300", &dir, None, false);
        assert!(text.starts_with("It goes machine-wide in"), "{text}");
        assert!(!text.contains("  "), "{text}");
        let none: Result<std::path::PathBuf, String> = Err("per-user Imperium".into());
        assert_eq!(
            where_it_goes("b100", &none, Some("b200"), true),
            "It is installed for you only (per-user Imperium)"
        );
    }

    #[test]
    fn the_status_line_names_the_reported_build_not_the_recorded_label() {
        let reported = imperium_local::runtime::build_number(Some("version: 13368 (0000000)"));
        assert_eq!(
            pack_label(true, reported, "b12180", "windows-x64-cuda13"),
            "b13368 build windows-x64-cuda13"
        );
        assert_eq!(
            pack_label(true, None, "b12180", "windows-x64-cuda13"),
            "unknown build windows-x64-cuda13"
        );
    }

    /// A listing of one model, from the JSON a daemon sends: `row` is put over a plain row.
    fn listing_with(row: serde_json::Value) -> LocalModelListResult {
        let mut model = serde_json::json!({
            "id": "qwen4", "runtime": "llamacpp", "path": "qwen4.gguf",
            "architecture": null, "quantization": "Q3_K_M", "parts": 1, "size_bytes": 1,
            "context_length": null, "required_bytes": 1, "placement": "gpu", "gpu_layers": 48,
            "loaded": false, "slots": 1, "slots_in_use": 0, "queued": 0,
        });
        for (key, value) in row.as_object().unwrap() {
            model[key] = value.clone();
        }
        serde_json::from_value(serde_json::json!({
            "enabled": true, "folders": [], "models": [model], "skipped": [],
            "hardware": null, "runtime": null, "local_enabled": true,
        }))
        .unwrap()
    }

    #[test]
    fn a_model_the_runtime_is_too_old_for_shows_the_remedy_and_not_a_switch() {
        let problem = "needs llama.cpp b12969 (commit 74e7f4465) or newer with the qwen4 \
                       tokenizer; run `imperium runtime update`";
        let listing = listing_with(serde_json::json!({"problem": problem, "enabled": false}));
        assert_eq!(
            model_state(&listing, &listing.models[0]),
            format!("cannot run here: {problem}")
        );
        let listing = listing_with(serde_json::json!({"enabled": false, "own_enabled": false}));
        assert_eq!(
            model_state(&listing, &listing.models[0]),
            "off (switched off); fits on gpu"
        );
    }

    #[test]
    fn experts_in_ram_show_in_the_fit() {
        let listing = listing_with(
            serde_json::json!({"placement": "gpu (experts in RAM)", "cpu_moe_layers": 12}),
        );
        assert_eq!(
            model_state(&listing, &listing.models[0]),
            "fits on gpu (experts in RAM)"
        );
    }

    #[test]
    fn installs_and_setups_are_refused_while_local_models_are_off() {
        let mut settings =
            imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
                .settings()
                .unwrap();
        for what in [
            "installing the llama.cpp runtime",
            "updating the llama.cpp runtime",
            "setting up vLLM",
        ] {
            let error = refuse_while_local_off(&settings, what)
                .unwrap_err()
                .to_string();
            assert!(error.starts_with(what), "{error}");
            assert!(error.contains("models.local.enabled true"), "{error}");
        }
        settings.models.local.enabled = true;
        assert!(refuse_while_local_off(&settings, "installing the llama.cpp runtime").is_ok());
    }
}

#[cfg(test)]
mod caller_rule_tests {
    use super::{CallerSeen, Verdict, caller_rule, judge_at};

    fn seen(verdict: Verdict) -> CallerSeen {
        CallerSeen {
            verdict,
            ssh: false,
            daemon_running: false,
        }
    }

    #[test]
    fn over_ssh_only_a_running_daemon_refuses() {
        let rule = |ssh, daemon_running| {
            let caller = CallerSeen {
                ssh,
                daemon_running,
                ..seen(Verdict::Unknown)
            };
            caller_rule("installing", "Local models", caller)
        };
        let refused = rule(true, true).unwrap_err().to_string();
        assert!(refused.contains("came through SSH"), "{refused}");
        assert!(rule(true, false).unwrap().is_some());
        assert!(rule(false, true).unwrap().is_some());

        let data = tempfile::tempdir().unwrap();
        let caller = CallerSeen {
            ssh: true,
            daemon_running: true,
            ..seen(Verdict::Unknown)
        };
        assert!(judge_at(data.path(), "approving a thing", "the app", caller).is_err());
        let written =
            std::fs::read_to_string(data.path().join(crate::caller_record::FILE)).unwrap();
        let line: serde_json::Value = serde_json::from_str(written.trim()).unwrap();
        assert_eq!(line["caller"], "unknown");
        assert_eq!(line["allowed"], false);
    }

    #[test]
    fn only_evidence_of_an_agent_refuses() {
        let rule = |verdict| caller_rule("installing", "Local models", seen(verdict));
        assert_eq!(rule(Verdict::User).unwrap(), None);
        assert!(rule(Verdict::Unknown).unwrap().unwrap().contains("unknown"));
        let agent = rule(Verdict::Agent).unwrap_err().to_string();
        assert!(agent.contains("an agent is behind"), "{agent}");
        assert!(agent.contains("Local models in the app"), "{agent}");
    }

    #[test]
    fn who_ran_a_command_is_recorded_and_refusals_too() {
        let data = tempfile::tempdir().unwrap();
        let judge = |verdict| judge_at(data.path(), "approving a thing", "the app", seen(verdict));
        assert!(judge(Verdict::User).is_ok());
        assert!(judge(Verdict::Agent).is_err());
        assert!(judge(Verdict::Unknown).unwrap().is_some());
        let written =
            std::fs::read_to_string(data.path().join(crate::caller_record::FILE)).unwrap();
        let lines: Vec<serde_json::Value> = written
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let seen: Vec<_> = lines
            .iter()
            .map(|line| {
                (
                    line["caller"].as_str().unwrap(),
                    line["allowed"].as_bool().unwrap(),
                )
            })
            .collect();
        assert_eq!(seen, [("user", true), ("agent", false), ("unknown", true)]);
        assert_eq!(lines[0]["command"], "approving a thing");
        assert!(lines[0]["time"].as_u64().unwrap() > 0);
    }

    #[test]
    fn a_command_that_cannot_be_recorded_does_not_run() {
        let data = tempfile::tempdir().unwrap();
        // A folder where the file should be.
        std::fs::create_dir(data.path().join(crate::caller_record::FILE)).unwrap();
        for verdict in [Verdict::User, Verdict::Unknown] {
            let error =
                judge_at(data.path(), "approving a thing", "the app", seen(verdict)).unwrap_err();
            let error = format!("{error:#}");
            assert!(error.contains("did not run"), "{error}");
            assert!(error.contains(crate::caller_record::FILE), "{error}");
        }
    }
}
