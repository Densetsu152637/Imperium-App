//! Evaluation sessions: one task through the real agent loop with a harness variant, recorded
//! subagents, a root model of its own and unattended permission handling, made by
//! `session.eval_create` for `imperium run` (docs/03-agent-engine.md#running-evals-through-the-harness-implemented).
//!
//! The session is an ordinary one in everything the user's configuration decides: its working
//! folders, the permission rules and path grants of its environment, the isolation tier, and the
//! folders the safety floor guards. What it leaves out is what makes a run differ between
//! machines: the user's models, memory, skills, hooks, MCP servers, personality and project
//! instructions.

pub mod evaluation;
pub(crate) mod promote;
mod ratio;
mod record;
mod replay;
pub(crate) mod review;
pub(crate) mod scored_suite;
pub mod suite;
mod task_scope;
mod throwaway;
pub mod trace;
pub use throwaway::{run_sandbox_launcher_if_asked, set_sandbox_launcher};
pub(crate) mod variant;
mod workflow;

use imperium_protocol::session::StopCause;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use imperium_api::{Effort, PermissionMode, Pricing, ToolProvider};
use imperium_config::HarnessMode;
use imperium_engine::ratio::lang::frame::{Card, Prices};
use imperium_engine::ratio::lang::host::Structured;
use imperium_engine::ratio::{
    Harness, HarnessTape, HarnessTurn, HarnessWatch, Keys, MemoryJournal, RunRecord, StoreJournal,
};
use imperium_engine::{
    ChatClient, ChatClients, Endpoint, ResolvedModel, Session, SubagentReplay, ToolWatch,
};
use imperium_models::OpenAiCompatible;
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    EvalEnd, EvalExpectation, EvalHarness, EvalMetric, EvalOptions, EvalPermission, EvalQuestion,
    EvalResult, EvalSandbox, EvalSandboxMode, EvalSandboxOptions, EvalScore, EvalSubagentHarness,
    EvalTapeMode, EvalTapeReport, EvalToolLoading, EvalTrustSite, EvalVariant, PromptPreview,
    SANDBOX_UNAVAILABLE, ToolEdits,
};
use imperium_protocol::session::{AgentEvent, PermissionDecision, ROOT_AGENT, SessionEvent};
use imperium_web::{SearchFuture, SearchProvider, Web, WebError, WebTools};
use tokio::sync::broadcast::error::RecvError;

pub(crate) use ratio::{RunHarness, RunSubagents, RunTrust};
use record::{Ceilings, Recorder, Secrets, Shared, Watch};
use replay::Replay;
use variant::{LoopFlags, Placeholders};

/// What `{workspace}` stands for in a prompt that is hashed or printed without a real folder.
pub(crate) const WORKSPACE_PLACEHOLDER: &str = "{workspace}";

/// What the stand-in model of a preview is sent.
pub(crate) const PREVIEW_MESSAGE: &str = "print-prompt";

/// Everything an evaluation session keeps beside the engine's own state.
#[derive(Debug)]
pub(crate) struct EvalRun {
    record: Shared,
    replay: Option<Arc<Replay>>,
    variant: Arc<EvalVariant>,
    asks: Mutex<Asks>,
    /// How the root's turn ended and its last plan, from the session's events: the daemon is
    /// the authority on it, whatever a client saw of the notifications.
    progress: Mutex<Progress>,
    /// The environment this run made for its folder, deleted with the session.
    ephemeral_env: Mutex<Option<String>>,
    /// What the run asked of the throwaway sandbox (`--sandbox`).
    sandbox: EvalSandboxMode,
    /// How the throwaway sandbox is made (`--sandbox-*`).
    sandbox_options: EvalSandboxOptions,
    /// The run's throwaway sandbox, once the session is made, until it ends.
    throwaway: Mutex<throwaway::State>,
    /// The run's Ratio harness, once resolved, and how its last turn ended.
    harness: Mutex<Option<HarnessRecord>>,
    /// The harness the run chose for its subagents, once resolved.
    subagent_harness: Mutex<Option<EvalSubagentHarness>>,
    /// What the harness's requests carried that is labelled secret.
    secrets: Mutex<Secrets>,
    /// A `--suite` run's state.
    pub(crate) suite: scored_suite::Slot,
}

/// A run's Ratio harness and its last turn.
#[derive(Debug, Clone)]
struct HarnessRecord {
    name: String,
    version: Option<String>,
    hash: String,
    closure_hash: String,
    source: String,
    trust_sites: Vec<EvalTrustSite>,
    turn: Option<HarnessTurn>,
}

/// Where a run's commands can run, before the run is made: the backend this machine has (its
/// probe runs the real thing once), or why there is none. Without one every command is refused.
pub(crate) fn sandbox_status(mode: EvalSandboxMode, workspace: Option<&str>) -> EvalSandbox {
    if mode == EvalSandboxMode::None {
        return throwaway::status(mode, Err("")).0;
    }
    let backend = throwaway::backend(workspace.map(std::path::Path::new));
    throwaway::status(
        mode,
        backend
            .as_ref()
            .map(|(backend, _)| backend.as_ref())
            .map_err(String::as_str),
    )
    .0
}

/// The refusal of a run that requires a throwaway sandbox (`--sandbox require`) where there is
/// none, before the session is made, so no model is called. Its data carries the exit reason
/// and the `sandbox` block for the command's JSON.
pub(crate) fn sandbox_refusal(
    options: &EvalOptions,
    workspace: Option<&str>,
) -> Option<ErrorObject> {
    if options.sandbox != EvalSandboxMode::Require {
        return None;
    }
    let status = sandbox_status(options.sandbox, workspace);
    if status.available {
        return None;
    }
    let reason = status.reason.clone().unwrap_or_default();
    Some(ErrorObject {
        code: codes::INVALID_PARAMS,
        message: format!(
            "the run requires a throwaway sandbox (--sandbox require), and none is available \
             here: {reason}"
        ),
        data: Some(serde_json::json!({
            "exit_reason": SANDBOX_UNAVAILABLE,
            "sandbox": status,
        })),
    })
}

#[derive(Debug, Default)]
struct Progress {
    ended: Option<EvalEnd>,
    plan: Option<serde_json::Value>,
    /// The context figures of a run with the `task_scope` flag.
    tally: task_scope::Tally,
}

#[derive(Debug, Default)]
struct Asks {
    permissions: Vec<EvalPermission>,
    questions: Vec<EvalQuestion>,
}

/// The root of a thought's evaluation: the engine offers it no tool, so it can call none, start
/// no agent and write nothing.
pub(crate) fn tool_less_agent() -> imperium_extensions::AgentDef {
    imperium_extensions::AgentDef {
        machine: None,
        name: "thought-evaluation".into(),
        description: String::new(),
        tools: None,
        no_tools: true,
        model: None,
        tier: None,
        skills: Vec::new(),
        namespace: None,
        prompt: String::new(),
        harness: None,
        harness_settings: BTreeMap::new(),
        origin: imperium_extensions::BUILTIN_ORIGIN.into(),
        path: std::path::PathBuf::new(),
    }
}

/// An evaluation request checked and turned into what the session is built from.
#[derive(Debug)]
pub(crate) struct Prepared {
    pub run: Arc<EvalRun>,
    /// The harness this run's root runs instead of the resolved one: a candidate being
    /// evaluated. Never set from the wire.
    pub candidate: Option<imperium_engine::ratio::Program>,
    /// The root has no tools at all, so no delegation either: the evaluation of a thought.
    /// Never set from the wire.
    pub tool_less: bool,
    pub model: ResolvedModel,
    extra_body: Option<serde_json::Value>,
    placeholders: Placeholders,
    pricing: Option<Pricing>,
    pub gate: Arc<Ceilings>,
    pub tools: Vec<Arc<dyn ToolProvider>>,
    pub flags: LoopFlags,
    pub permission_mode: PermissionMode,
    /// `--allow`, parsed: the run's own allow rules, for its sandbox.
    pub allows: Arc<imperium_policy::rules::RuleSet>,
    pub effort: Option<Effort>,
    pub agent: Option<String>,
    /// `--escalation std:consul_escalation`: bind the fixed Consul escalation for this run. Off
    /// unless the request asked; the user's config never turns it on for an evaluation.
    pub escalation: bool,
    /// `--plugin-dir`: the plugin folders whose skills (and nothing else) the session has.
    pub plugin_dirs: Vec<std::path::PathBuf>,
    /// The single explicit workflow pack for this run, loaded before session creation.
    pub workflow_pack: Option<imperium_workflow::Pack>,
    pub timeout_s: Option<u64>,
    pub subagent_replay: Option<Arc<dyn SubagentReplay>>,
    /// Answer every model call with a fixed reply (a prompt preview).
    pub preview: bool,
    /// The Ratio harness the root agent runs (`--harness`), resolved when the session is made.
    pub harness: Option<String>,
    /// `--mode`: the run's mode, when it named one; unset, the environment's default decides.
    pub mode: Option<imperium_protocol::methods::SessionMode>,
    /// `--print-prompt --harness`: the harness whose entry the preview shows.
    pub preview_harness: Option<String>,
    /// `--model-alias`: each name to the run's own model (`None`) or another model id at its
    /// endpoint.
    pub aliases: BTreeMap<String, Option<String>>,
    cost_cap: Option<u64>,
    token_cap: Option<u64>,
    card: Card,
    /// `--ratio-tape`: record the harness's turn, or replay it.
    tape: Option<HarnessTape>,
    /// `--subagent-harness` and `--force-subagent-harness`.
    pub subagent_harness: Option<String>,
    pub force_subagent_harness: bool,
}

impl Prepared {
    #[cfg(test)]
    pub(crate) fn pricing(&self) -> Option<&Pricing> {
        self.pricing.as_ref()
    }

    /// Runs on `model`, a resolved one, priced as it is priced.
    pub(crate) fn use_model(&mut self, model: ResolvedModel) {
        self.pricing = model.pricing;
        self.model = model;
    }

    /// The model clients for the session: the endpoint's own, wrapped to record and to apply
    /// the variant.
    pub(crate) fn clients(&self) -> ChatClients {
        let mut clients = ChatClients::default();
        let record = Arc::clone(&self.run.record);
        let variant = Arc::clone(&self.run.variant);
        let extra_body = self.extra_body.clone();
        let (placeholders, pricing, preview) = (self.placeholders, self.pricing, self.preview);
        // An alias to another model of the endpoint is priced from that model's own card, and
        // the run has no prices for it: only the run's own model is priced.
        let unpriced: Arc<[String]> = self
            .aliases
            .values()
            .flatten()
            .filter(|id| **id != self.model.model)
            .cloned()
            .collect();
        let cloud_unpriced = Arc::clone(&unpriced);
        // A session of the run that reaches an Imperium Cloud model (a subagent routed to one) is
        // recorded and held to the ceilings like any other call, never made around them.
        let (cloud_record, cloud_variant) = (Arc::clone(&record), Arc::clone(&variant));
        clients.register("imperium", move |_http, endpoint| {
            Arc::new(Recorder {
                inner: (!preview).then(|| -> Arc<dyn ChatClient> {
                    Arc::new(imperium_models::ImperiumClient::new(endpoint))
                }),
                record: Arc::clone(&cloud_record),
                variant: Arc::clone(&cloud_variant),
                placeholders,
                pricing,
                unpriced: cloud_unpriced.clone(),
            })
        });
        clients.register("openai", move |http, endpoint| {
            // Extra body fields are Chat Completions fields, so a run that sets them stays on
            // that API; otherwise the run reaches a model as a session does.
            let real: Arc<dyn ChatClient> = match &extra_body {
                Some(extra) => Arc::new(
                    OpenAiCompatible::new(http.clone(), endpoint).with_extra_body(extra.clone()),
                ),
                None if imperium_models::uses_messages_api(
                    imperium_models::DEFAULT_KIND,
                    &endpoint.base_url,
                ) =>
                {
                    Arc::new(imperium_models::AnthropicMessages::new(endpoint))
                }
                None => Arc::new(OpenAiCompatible::new(http.clone(), endpoint)),
            };
            Arc::new(Recorder {
                inner: (!preview).then_some(real),
                record: Arc::clone(&record),
                variant: Arc::clone(&variant),
                placeholders,
                pricing,
                unpriced: Arc::clone(&unpriced),
            })
        });
        clients
    }

    /// Checks `options` and builds what a session needs. Every error is the client's to fix.
    pub(crate) fn new(options: &EvalOptions, preview: bool) -> Result<Prepared, String> {
        let flags = variant::validate(&options.variant)?;
        let permission_mode = match options.permission_mode.as_deref() {
            None => PermissionMode::Default,
            Some(text) => text
                .parse::<PermissionMode>()
                .map_err(|error| error.to_string())?,
        };
        if permission_mode == PermissionMode::Auto {
            return Err(
                "permission mode auto asks a classifier model about each call, which a \
                 deterministic eval does not do: use default, plan, ask, accept_edits or full"
                    .into(),
            );
        }
        let asked_mode = permission_mode;
        let permission_mode = at_most_default(asked_mode);
        let plugin_dirs = options
            .plugin_dirs
            .iter()
            .map(|dir| {
                let path = std::path::PathBuf::from(dir);
                if path.is_absolute() && path.is_dir() {
                    Ok(path)
                } else {
                    Err(format!(
                        "the plugin folder {dir} is not the absolute path of a folder"
                    ))
                }
            })
            .collect::<Result<Vec<_>, String>>()?;
        let workflow_pack = options
            .workflow_pack_dir
            .as_deref()
            .map(workflow::load)
            .transpose()?;
        let pricing = match (options.model.price_in, options.model.price_out) {
            (None, None) => None,
            (input, output) => Some(Pricing {
                input_usd_per_mtok: input.unwrap_or(0.0),
                output_usd_per_mtok: output.unwrap_or(0.0),
                cached_input_usd_per_mtok: None,
                cache_write_usd_per_mtok: None,
            }),
        };
        if options.cost_ceiling_usd.is_some() && pricing.is_none() {
            return Err("a cost ceiling needs prices (price_in and price_out)".into());
        }
        let effort = match options.model.effort.as_deref() {
            Some(text) => Some(text.parse::<Effort>().map_err(|error| error.to_string())?),
            None => flags.effort,
        };
        let replay = match &options.replay {
            Some(replies) => {
                replay::validate(replies)?;
                Some(Arc::new(Replay::new(replies.clone())))
            }
            None => None,
        };
        let extra_body = match &options.model.chat_template_kwargs {
            Some(serde_json::Value::Object(map)) if !map.is_empty() => Some(
                serde_json::json!({ "chat_template_kwargs": serde_json::Value::Object(map.clone()) }),
            ),
            Some(serde_json::Value::Object(_)) | None => None,
            Some(_) => return Err("chat_template_kwargs must be a JSON object".into()),
        };
        let url = options.model.base_url.as_str();
        if !preview && !url.starts_with("http://") && !url.starts_with("https://") {
            return Err("the model's base_url must be an http or https URL".into());
        }
        let record: Shared = Shared::default();
        if permission_mode != asked_mode && asked_mode != PermissionMode::Default {
            record::lock(&record).warnings.push(format!(
                "the permission mode {asked_mode} was lowered to {permission_mode}: an evaluation \
                 run never allows more, and a call that would ask is denied"
            ));
        }
        let variant = Arc::new(options.variant.clone());
        let placeholders = Placeholders {
            context_tokens: options.model.context_tokens,
        };
        let model = ResolvedModel {
            spec: format!("eval:{}", options.model.model_id),
            endpoint: Endpoint {
                base_url: options.model.base_url.clone(),
                api_key: options.model.api_key.clone(),
            },
            model: options.model.model_id.clone(),
            pricing,
            local: false,
            context_window: options.model.context_tokens,
            kind: "openai".into(),
            reasoning: effort.map(|_| true),
        };
        let web: Arc<dyn ToolProvider> = Arc::new(WebTools {
            web: Web::new(Some(Arc::new(OfflineSearch))),
            allow_domains: Vec::new(),
            browser: None,
            downloads: None,
        });
        let gate = Arc::new(Ceilings {
            record: Arc::clone(&record),
            cost_usd: options.cost_ceiling_usd,
            tokens: options.token_ceiling,
        });
        if options.mode == Some(imperium_protocol::methods::SessionMode::Chat)
            && options.harness.is_some()
        {
            return Err(
                "--mode chat runs the native loop: drop --harness, or use --mode code".into(),
            );
        }
        if options.force_subagent_harness && options.subagent_harness.is_none() {
            return Err("--force-subagent-harness needs --subagent-harness".into());
        }
        let runs_a_harness = options.harness.is_some()
            || options.subagent_harness.is_some()
            || options.mode == Some(imperium_protocol::methods::SessionMode::Code);
        if !flags.ratio.is_empty() && !runs_a_harness {
            return Err(
                "a --flag ratio.<name> is for a Ratio harness: give --harness, --subagent-harness \
                 or --mode code"
                    .into(),
            );
        }
        let aliases = aliases(options)?;
        let tape = match &options.ratio_tape {
            None => None,
            Some(_) if options.harness.is_none() => {
                return Err(
                    "--ratio-tape records or replays a Ratio harness: give --harness".into(),
                );
            }
            Some(tape) => Some(match (tape.mode, &tape.tape) {
                (EvalTapeMode::Record, _) => HarnessTape::Record,
                (EvalTapeMode::Full, _) => HarnessTape::RecordFull,
                (EvalTapeMode::Replay, Some(text)) => HarnessTape::Replay(text.clone()),
                (EvalTapeMode::Lenient, Some(text)) => HarnessTape::Lenient(text.clone()),
                (EvalTapeMode::Replay | EvalTapeMode::Lenient, None) => {
                    return Err("--ratio-tape replay needs the tape".into());
                }
            }),
        };
        if options.ratio_tape.is_some() && preview {
            return Err("--print-prompt does not record or replay a tape".into());
        }
        // Micro-units of money per million tokens, as Ratio's model cards price.
        let micros = |usd: f64| (usd * 1_000_000.0).round().max(0.0) as u64;
        let card = Card {
            max_output: None,
            window: options.model.context_tokens,
            prices: pricing.as_ref().map(|p| Prices {
                input: micros(p.input_usd_per_mtok),
                output: micros(p.output_usd_per_mtok),
            }),
            local: false,
            // No constrained decoding or log probabilities yet.
            structured: Structured::None,
            logprobs: false,
            thinking_cap: false,
            reasoning_stream: false,
        };
        let subagent_replay = replay
            .clone()
            .map(|replay| -> Arc<dyn SubagentReplay> { replay });
        if flags.code_mode != HarnessMode::Off {
            let on = flags.code_mode == HarnessMode::On || options.model.local;
            record::lock(&record).code_mode = Some(imperium_protocol::methods::EvalCodeMode {
                mode: if on { "on" } else { "auto" }.to_string(),
                programs: Vec::new(),
            });
        }
        let flags = LoopFlags {
            code_mode: match flags.code_mode {
                HarnessMode::Auto if options.model.local => HarnessMode::On,
                other => other,
            },
            // `auto` means on for a model that runs on this machine, which the engine cannot
            // tell here (it has no local runtime), so the request says it.
            harness: match flags.harness {
                HarnessMode::Auto if options.model.local => HarnessMode::On,
                other => other,
            },
            // The same for the reactive tool list; unlike `harness` its default is `off`.
            tool_loading: match flags.tool_loading {
                HarnessMode::Auto if options.model.local => HarnessMode::On,
                HarnessMode::Auto => HarnessMode::Off,
                other => other,
            },
            // And for task scopes; its default is `off`.
            task_scope: match flags.task_scope {
                HarnessMode::Auto if options.model.local => HarnessMode::On,
                HarnessMode::Auto => HarnessMode::Off,
                other => other,
            },
            ..flags
        };
        let task_scope = variant.flags.contains_key("task_scope").then_some(
            if flags.task_scope == HarnessMode::On {
                "on"
            } else {
                "off"
            },
        );
        let allows = run_allows(&options.allow)?;
        Ok(Prepared {
            escalation: false,
            allows,
            candidate: None,
            tool_less: false,
            run: Arc::new(EvalRun {
                record,
                replay,
                variant,
                asks: Mutex::new(Asks::default()),
                progress: Mutex::new(Progress {
                    tally: task_scope::Tally::new(task_scope),
                    ..Progress::default()
                }),
                ephemeral_env: Mutex::new(None),
                sandbox: options.sandbox,
                sandbox_options: options.sandbox_options.clone(),
                throwaway: Mutex::new(throwaway::State::default()),
                harness: Mutex::new(None),
                subagent_harness: Mutex::new(None),
                secrets: Mutex::default(),
                suite: scored_suite::Slot::default(),
            }),
            model,
            extra_body,
            placeholders,
            pricing,
            gate,
            tools: vec![web],
            flags,
            permission_mode,
            effort,
            agent: options.agent.clone(),
            plugin_dirs,
            workflow_pack,
            timeout_s: options.timeout_s,
            subagent_replay,
            preview,
            // A preview runs the native loop for the engine's assembled prompt and adds the
            // harness's entry to it afterwards (`preview_harness`), so no harness turn runs.
            harness: if preview {
                None
            } else {
                options.harness.clone()
            },
            mode: options.mode,
            preview_harness: if preview {
                options.harness.clone()
            } else {
                None
            },
            aliases,
            cost_cap: options.cost_ceiling_usd.map(micros),
            token_cap: options.token_ceiling,
            card,
            tape,
            subagent_harness: options.subagent_harness.clone().filter(|_| !preview),
            force_subagent_harness: options.force_subagent_harness,
        })
    }

    /// `ratio.trust` for the packages of this run.
    pub(crate) fn trust(&self, settings: &imperium_config::Settings) -> RunTrust {
        RunTrust {
            flags: self.flags.ratio.clone(),
            set: settings.ratio.trust,
        }
    }

    /// The interpreter's limits for the run: the configuration's, lowered by its flags.
    fn limits(
        &self,
        settings: &imperium_config::Settings,
    ) -> Result<imperium_engine::ratio::lang::Limits, String> {
        let limits = self.flags.ratio.lowered(&settings.ratio.limits)?;
        Ok(crate::harnesses::limits(&limits))
    }

    /// What a run's subagent harnesses share: the run's model names, caps and card, headless.
    ///
    /// # Errors
    ///
    /// A `--flag ratio.<limit>` that raises a limit.
    pub(crate) fn subagent_base(
        &self,
        settings: &imperium_config::Settings,
    ) -> Result<crate::harnesses::HarnessBase, String> {
        Ok(crate::harnesses::HarnessBase {
            aliases: self.aliases.clone(),
            headless: true,
            cost_cap: self.cost_cap,
            token_cap: self.token_cap,
            card: self.card,
            limits: self.limits(settings)?,
        })
    }

    /// The engine's harness for a resolved package: the run's aliases, caps and model card,
    /// `[harness.settings]` of the user's configuration, and this run as its watch.
    pub(crate) fn harness_for(
        &self,
        resolved: crate::harnesses::Resolved,
        trust_sites: Vec<EvalTrustSite>,
        settings: &imperium_config::Settings,
        harness_settings: BTreeMap<String, BTreeMap<String, String>>,
        user_tape_key: Option<&[u8; 32]>,
    ) -> Result<Harness, String> {
        let limits = self.limits(settings)?;
        let program = self.candidate.clone().unwrap_or(resolved.program);
        *self
            .run
            .harness
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(HarnessRecord {
            name: program.name.clone(),
            version: program.version.clone(),
            hash: program.hash.clone(),
            closure_hash: program.closure_hash.clone(),
            source: resolved.source.clone(),
            trust_sites,
            turn: None,
        });
        // A run never resumes: its key and its store's journal live as long as it does
        // (a resumable session keeps them, sealed: `crate::ratio_state`). Its tape
        // names labelled values under the user's tape key, so a tape replays in another run.
        let (_, keys): ([u8; 32], Keys) = Keys::fresh()?;
        let keys = match user_tape_key {
            Some(user) => keys.with_user_tape(user),
            None => keys,
        };
        self.run.secrets().key = Some(keys.redact());
        Ok(Harness {
            program,
            source: resolved.source,
            aliases: self.aliases.clone(),
            settings: harness_settings,
            headless: true,
            cost_cap: self.cost_cap,
            token_cap: self.token_cap,
            card: self.card,
            watch: Some(Arc::clone(&self.run) as Arc<dyn HarnessWatch>),
            keys,
            journal: Arc::new(MemoryJournal::default()) as Arc<dyn StoreJournal>,
            tape: self.tape.clone(),
            store: Arc::default(),
            limits,
        })
    }
}

/// `--allow`, parsed; an entry that cannot be used refuses the run.
fn run_allows(rules: &[String]) -> Result<Arc<imperium_policy::rules::RuleSet>, String> {
    let (set, skipped) = imperium_policy::permissions::parse_lists(rules, &[], &[]);
    if skipped.is_empty() {
        Ok(Arc::new(set))
    } else {
        Err(format!("--allow: {}", skipped.join("; ")))
    }
}

/// The mode a run is held to: nobody is there to answer, so `default` and every wider mode
/// become `dont_ask`, and a stricter one stays. A call that would ask is denied.
pub(crate) fn at_most_default(mode: PermissionMode) -> PermissionMode {
    match mode {
        PermissionMode::Plan | PermissionMode::DontAsk | PermissionMode::Ask => mode,
        PermissionMode::Default
        | PermissionMode::Auto
        | PermissionMode::AcceptEdits
        | PermissionMode::Full => PermissionMode::DontAsk,
    }
}

/// `--model-alias`: every target is the run's own endpoint, `root` or `<base url>#<model id>`
/// with the run's own base URL, never the user's catalogue or another endpoint.
fn aliases(options: &EvalOptions) -> Result<BTreeMap<String, Option<String>>, String> {
    let mut out = BTreeMap::new();
    for alias in &options.model_aliases {
        let name = alias.name.trim();
        if name.is_empty() {
            return Err("--model-alias needs a name: <name>=<target>".into());
        }
        let target = alias.target.trim();
        let resolved = if target == imperium_engine::ratio::ROOT_MODEL {
            None
        } else {
            match target.split_once('#') {
                Some((url, id))
                    if url.trim_end_matches('/')
                        == options.model.base_url.trim_end_matches('/')
                        && !id.trim().is_empty() =>
                {
                    Some(id.trim().to_owned())
                }
                _ => {
                    return Err(format!(
                        "--model-alias {name}={target} was refused: an alias resolves only to the \
                         run's own endpoint, `root` or `{}#<model id>`, never to a model of your \
                         catalogue or another endpoint",
                        options.model.base_url
                    ));
                }
            }
        };
        if out.insert(name.to_owned(), resolved).is_some() {
            return Err(format!("--model-alias {name} is given twice"));
        }
    }
    Ok(out)
}

/// Web search with no results: the tool is offered (its schema is part of the prompt under test)
/// but nothing leaves the machine.
#[derive(Debug)]
struct OfflineSearch;

impl SearchProvider for OfflineSearch {
    fn search<'a>(
        &'a self,
        _http: &'a reqwest::Client,
        _query: &'a str,
        _count: usize,
    ) -> SearchFuture<'a> {
        Box::pin(async {
            Err(WebError::Http(
                "web search is turned off in headless evals; do not retry it. Use the files in the workspace, or say the step needs the web."
                    .into(),
            ))
        })
    }
}

impl EvalRun {
    /// The variant's edits of the root agent's tools, which the engine applies at its model
    /// boundary.
    pub(crate) fn tool_edits(&self) -> ToolEdits {
        self.variant.tools.clone()
    }

    /// Adds a line to the result's warnings.
    pub(crate) fn warn(&self, message: &str) {
        record::lock(&self.record)
            .warnings
            .push(message.to_string());
    }

    /// What the engine reports about the root agent's tools.
    pub(crate) fn tool_watch(&self) -> Arc<dyn ToolWatch> {
        Arc::new(Watch {
            record: Arc::clone(&self.record),
        })
    }

    fn secrets(&self) -> std::sync::MutexGuard<'_, Secrets> {
        self.secrets.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes the harness the run chose for its subagents, for its result.
    pub(crate) fn set_subagent_harness(&self, chosen: EvalSubagentHarness) {
        *self
            .subagent_harness
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(chosen);
    }

    /// The run's harness and its last turn, for its result.
    fn harness_result(&self) -> Option<EvalHarness> {
        let record = self
            .harness
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()?;
        let (reply, status, error) = match &record.turn {
            Some(turn) => self.ended(turn),
            None => (None, None, None),
        };
        let (tape, tape_report, recorded) = match record.turn {
            Some(turn) => (turn.tape, turn.tape_report, turn.record),
            None => (None, None, RunRecord::default()),
        };
        Some(EvalHarness {
            name: record.name,
            version: record.version,
            hash: record.hash,
            closure_hash: record.closure_hash,
            source: record.source,
            reply,
            status,
            error,
            metrics: recorded
                .metrics
                .into_iter()
                .map(|(name, value, tags)| EvalMetric { name, value, tags })
                .collect(),
            labels: recorded.labels,
            tape,
            ratio_version: Some(imperium_engine::ratio::lang::VERSION.to_owned()),
            ir_version: Some(imperium_engine::ratio::lang::IR_VERSION),
            tape_version: Some(imperium_engine::ratio::lang::TAPE_VERSION),
            scores: recorded
                .scores
                .into_iter()
                .map(|(name, value, reason)| EvalScore {
                    name,
                    value,
                    reason,
                })
                .collect(),
            expectations: recorded
                .expectations
                .into_iter()
                .map(|(name, passed)| EvalExpectation { name, passed })
                .collect(),
            trust_sites: record.trust_sites,
            // An evaluation session is never given `write_harness`, so a run writes no package.
            authored: Vec::new(),
            tape_report: tape_report.map(|report| EvalTapeReport {
                mode: report.mode.to_owned(),
                entries: report.entries,
                replayed: report.replayed,
                diverged: report.diverged,
                redacted: report.redacted,
            }),
        })
    }

    /// The reply, status and error `turn` ended with; what is labelled secret is its digest.
    fn ended(&self, turn: &HarnessTurn) -> (Option<String>, Option<String>, Option<String>) {
        let shown = |text: &str, labels: imperium_engine::ratio::lang::Labels| {
            if labels.is_empty() {
                text.to_owned()
            } else {
                self.secrets().digest(text)
            }
        };
        match &turn.reply {
            Ok(reply) => (
                Some(shown(&reply.text, reply.labels)),
                Some(reply.status.clone()),
                None,
            ),
            Err((kind, message)) => {
                let message = shown(message, turn.labels);
                (None, None, Some(format!("{kind}: {message}")))
            }
        }
    }

    /// What the session recorded, with the prompt's identity from its first request.
    pub(crate) fn result(&self, workspace_root: &str) -> EvalResult {
        // Before any other lock: it takes the progress lock itself, and may read the copy back.
        let sandbox = self.sandbox_result();
        // And this one takes the secrets' lock.
        let harness = self.harness_result();
        let record = record::lock(&self.record);
        let secrets = self.secrets();
        let (prompt_hash, template) = match &record.first_root {
            Some(first) => {
                let template = |prompt: &str| prompt.replace(workspace_root, WORKSPACE_PLACEHOLDER);
                let shown = secrets.request(first);
                (
                    // Of the prompt as it was sent, so equal prompts have equal hashes.
                    Some(variant::prompt_hash(
                        &template(&first.system_prompt),
                        &first.tools,
                    )),
                    Some(template(&shown.system_prompt)),
                )
            }
            None => (None, None),
        };
        let asks = self.asks.lock().unwrap_or_else(PoisonError::into_inner);
        let progress = self.progress.lock().unwrap_or_else(PoisonError::into_inner);
        let task_scope = progress.tally.report(
            record.root.prompt_tokens + record.subagents.prompt_tokens,
            record.root.cached_tokens + record.subagents.cached_tokens,
        );
        EvalResult {
            variant_config_hash: variant::config_hash(&self.variant),
            prompt_hash,
            system_prompt_template: template,
            first_request: record.first_root.as_ref().map(|r| secrets.request(r)),
            last_request: record.last_root.as_ref().map(|r| secrets.request(r)),
            last_reply: self.suite.reply().unwrap_or_else(|| {
                record
                    .last_reply
                    .as_ref()
                    .map(|reply| secrets.reply(record.last_root.as_ref(), reply))
            }),
            effort_sent: record.effort_sent.clone(),
            root: record.root,
            subagents: record.subagents,
            estimated_calls: record.estimated_calls,
            warnings: record.warnings.clone(),
            errors: record.errors.clone(),
            ceiling: record.ceiling.map(str::to_string),
            answered: self
                .replay
                .as_ref()
                .map(|replay| replay.answered())
                .unwrap_or_default(),
            replay: self.replay.as_ref().map(|replay| replay.summary()),
            permissions: asks.permissions.clone(),
            questions: asks.questions.clone(),
            workspace_root: workspace_root.to_string(),
            ended: progress.ended.clone(),
            plan: progress.plan.clone(),
            tool_loading: tool_loading(&record),
            sandbox: Some(sandbox),
            harness,
            subagent_harness: self
                .subagent_harness
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
            code_mode: record.code_mode.clone(),
            task_scope,
        }
    }

    /// Takes in one of the session's events: how the root's turn ended, and its plan.
    pub(crate) fn observe(&self, event: &AgentEvent) {
        let mut progress = self.progress.lock().unwrap_or_else(PoisonError::into_inner);
        let root = event.agent_id == ROOT_AGENT;
        // The figures count every agent of the run; the end and the plan are the root's.
        progress.tally.observe(event, root);
        if !root && !matches!(event.event, SessionEvent::Paused { .. }) {
            return;
        }
        let end = |reason: &str, message: Option<String>| EvalEnd {
            reason: reason.to_string(),
            message,
        };
        match &event.event {
            SessionEvent::PlanUpdated { plan } => {
                progress.plan = serde_json::to_value(plan).ok();
            }
            SessionEvent::TurnCompleted { .. } => {
                progress.ended.get_or_insert_with(|| end("completed", None));
            }
            SessionEvent::TurnFailed { message, .. } => {
                progress
                    .ended
                    .get_or_insert_with(|| end("failed", Some(message.clone())));
            }
            SessionEvent::Paused { reason, .. } => {
                progress
                    .ended
                    .get_or_insert_with(|| end("paused", Some(reason.clone())));
            }
            _ => {}
        }
    }

    /// Makes the run's throwaway sandbox for a session over `workspace` (none: an empty copy),
    /// and returns the tier its commands run under (one that refuses them all where there is no
    /// backend). `Ok(None)`: the run asked for no sandbox, so the session's commands stay refused
    /// and the caller's folders are read-only to it.
    /// An error refuses the run. A prompt preview runs no command and makes none.
    pub(crate) fn make_sandbox(
        &self,
        workspace: Option<&std::path::Path>,
        config: std::path::PathBuf,
        data: std::path::PathBuf,
        preview: bool,
    ) -> Result<Option<imperium_tools::Throwaway>, String> {
        if preview {
            return Ok(None);
        }
        let mode = self.sandbox;
        if !self.sandbox_options.is_default() && mode == EvalSandboxMode::None {
            return Err(
                "--sandbox-* options need a throwaway sandbox, and the run asked for none \
                 (--sandbox none)"
                    .into(),
            );
        }
        let backend = if mode == EvalSandboxMode::None {
            Err(String::new())
        } else {
            throwaway::backend(workspace)
        };
        self.throwaway_state().make(
            &throwaway::Making {
                mode,
                options: &self.sandbox_options,
                workspace,
                config,
                data,
            },
            backend,
        )
    }

    /// The run's copy, the session's only folder, when it has a throwaway sandbox.
    pub(crate) fn sandbox_folder(&self) -> Option<std::path::PathBuf> {
        self.throwaway_state().copy_folder()
    }

    /// The workspace the run's copy was made from, when it has a throwaway sandbox.
    pub(crate) fn sandbox_original(&self) -> Option<std::path::PathBuf> {
        self.throwaway_state().original_folder()
    }

    /// The tier the session's commands run under, when it has a throwaway sandbox.
    pub(crate) fn sandbox_tier(&self) -> Option<imperium_tools::Throwaway> {
        self.throwaway_state().tier()
    }

    /// Ends the run's sandbox: the session's background commands are stopped (so nothing writes
    /// the copy any more), then the copy is read back, applied when asked, and deleted. Once.
    pub(crate) fn end_sandbox(&self, session: &Session) {
        if !self.throwaway_state().pending() {
            return;
        }
        session.workspace().processes().stop_all_now();
        self.throwaway_state().finish();
    }

    /// [`EvalRun::end_sandbox`] on a blocking thread: it waits for the halted commands, and the
    /// tasks that run them must keep running meanwhile (on any runtime flavour).
    pub(crate) async fn end_sandbox_async(self: &Arc<Self>, session: &Arc<Session>) {
        let (run, session) = (Arc::clone(self), Arc::clone(session));
        let _ = tokio::task::spawn_blocking(move || run.end_sandbox(&session)).await;
    }

    /// Ends the run's sandbox now when the root's turn is already over in the session's history
    /// but the event pump has not got to its end event yet: a client that saw the end on its own
    /// subscription may ask for the result first, and must still see the changes.
    pub(crate) async fn end_sandbox_if_over(self: &Arc<Self>, session: &Arc<Session>) {
        if !self.throwaway_state().pending() {
            return;
        }
        let (history, _) = session.subscribe_with_history();
        if history.iter().any(ends_the_run) {
            self.end_sandbox_async(session).await;
        }
    }

    /// Deletes the run's folder, unread (the session is going).
    pub(crate) fn discard_sandbox(&self) {
        self.throwaway_state().discard();
    }

    /// Polls the run folder's size; past its cap the session is stopped and the run ends.
    fn watch_sandbox_disk(self: &Arc<Self>, session: &Arc<Session>) {
        let weak = Arc::downgrade(session);
        let run = Arc::downgrade(self);
        self.throwaway_state().watch_disk(move || {
            // Commands first (the running one too): the end is recorded, and the copy may then
            // be read back, only once nothing writes it.
            if let Some(session) = weak.upgrade() {
                session.stop_for(StopCause::Other);
                session.stop_processes_now();
            }
            if let Some(run) = run.upgrade() {
                let mut progress = run.progress.lock().unwrap_or_else(PoisonError::into_inner);
                progress.ended.get_or_insert(EvalEnd {
                    reason: "limit".into(),
                    message: Some("the run folder grew past its disk cap".into()),
                });
            }
        });
    }

    fn throwaway_state(&self) -> std::sync::MutexGuard<'_, throwaway::State> {
        self.throwaway
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The `sandbox` block: once the run has ended, with what it changed. A run whose end was
    /// seen only here (not through its events) is read back now.
    fn sandbox_result(&self) -> EvalSandbox {
        let ended = self
            .progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .ended
            .is_some();
        let mut state = self.throwaway_state();
        if ended && state.pending() {
            state.finish();
        }
        state
            .status()
            .unwrap_or_else(|| sandbox_status(self.sandbox, None))
    }

    /// The daemon stopped the session at its deadline.
    pub(crate) fn mark_timeout(&self) {
        let mut progress = self.progress.lock().unwrap_or_else(PoisonError::into_inner);
        progress.ended.get_or_insert(EvalEnd {
            reason: "timeout".into(),
            message: None,
        });
    }

    /// Remembers the environment this run claimed for its folder (released when it ends).
    pub(crate) fn set_ephemeral_env(&self, id: Option<String>) {
        *self
            .ephemeral_env
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = id;
    }

    /// The environment this run made, once.
    pub(crate) fn take_ephemeral_env(&self) -> Option<String> {
        self.ephemeral_env
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// The first request's prompt and tools, for a preview.
    pub(crate) fn preview(&self, workspace_root: &str) -> Option<PromptPreview> {
        let result = self.result(workspace_root);
        let first = result.first_request?;
        let template = result.system_prompt_template?;
        Some(PromptPreview {
            variant_config_hash: result.variant_config_hash,
            prompt_hash: result.prompt_hash?,
            system_prompt: template,
            tools: first.tools,
            warnings: result.warnings,
            deferred_tools: record::lock(&self.record)
                .tools
                .deferred
                .iter()
                .map(variant::tool_entry)
                .collect(),
            tool_loading: result.tool_loading,
            harness: None,
        })
    }
}

/// The two tools a reactive list ends with.
const LOADER_TOOLS: [&str; 2] = ["tool_search", "call_tool"];

/// How the root was offered its tools in this run, from its first request and what the engine
/// reported; `None` before the first request.
fn tool_loading(record: &record::Record) -> Option<EvalToolLoading> {
    let first = record.first_root.as_ref()?;
    let offered: Vec<String> = first
        .tools
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_string))
        .collect();
    let on = LOADER_TOOLS
        .iter()
        .all(|loader| offered.iter().any(|name| name == loader));
    let deferred: Vec<String> = if on {
        record
            .tools
            .deferred
            .iter()
            .map(|spec| spec.name.clone())
            .collect()
    } else {
        Vec::new()
    };
    let core = offered
        .into_iter()
        .filter(|name| !(on && LOADER_TOOLS.contains(&name.as_str())))
        .collect();
    let catalog_hash = on.then(|| {
        let entries: Vec<serde_json::Value> = record
            .tools
            .deferred
            .iter()
            .map(variant::tool_entry)
            .collect();
        variant::catalog_hash(&entries)
    });
    Some(EvalToolLoading {
        mode: if on { "on" } else { "off" }.into(),
        core,
        deferred,
        searched: record.tools.searched.clone(),
        called: record.tools.called.clone(),
        tool_bytes_by_call: record.tools.bytes_by_call.clone(),
        tool_list_changes: record.tools.changes,
        catalog_hash,
    })
}

/// Answers what an evaluation session asks, because nobody is there: a permission request is
/// denied and a batch of questions gets its recommended answers. It looks at the session's
/// history again after a lag, so a request whose event was dropped is still answered. It holds
/// the session only while it answers, so deleting the session ends it.
pub(crate) fn watch(session: &Arc<Session>, run: Arc<EvalRun>) {
    run.watch_sandbox_disk(session);
    let (history, mut events) = session.subscribe_with_history();
    let mut seen = history.len();
    let weak = Arc::downgrade(session);
    tokio::spawn(async move {
        let mut batch = history;
        loop {
            let Some(session) = weak.upgrade() else {
                break;
            };
            for event in batch.drain(..) {
                answer(&session, &run, event).await;
            }
            drop(session);
            match events.recv().await {
                Ok(event) => {
                    seen += 1;
                    batch.push(event);
                }
                Err(RecvError::Lagged(_)) => {
                    let Some(session) = weak.upgrade() else {
                        break;
                    };
                    let (history, fresh) = session.subscribe_with_history();
                    events = fresh;
                    let missed = history.len().saturating_sub(seen);
                    let from = history.len() - missed;
                    seen = history.len();
                    batch = history.into_iter().skip(from).collect();
                }
                Err(RecvError::Closed) => break,
            }
        }
    });
}

/// What the agent of an evaluation run is told with each denial.
const NOBODY_APPROVES: &str = "nobody approves requests in an evaluation run";

async fn answer(session: &Arc<Session>, run: &Arc<EvalRun>, event: AgentEvent) {
    // The root's turn is over: its commands stop and the copy is read back before the end is
    // recorded, so a client that sees the end also sees the changes.
    if ends_the_run(&event) {
        run.end_sandbox_async(session).await;
    }
    run.observe(&event);
    let mut asks = run.asks.lock().unwrap_or_else(PoisonError::into_inner);
    // `dont_ask` refuses without a request: recorded as the denied requests they stand for.
    // Each is kept before its `ToolFinished` is sent, so none is left when the run ends.
    asks.permissions.extend(
        session
            .take_unasked()
            .into_iter()
            .map(|call| EvalPermission {
                agent: call.agent,
                tool: call.tool,
                summary: call.summary,
                decision: "denied".into(),
            }),
    );
    match event.event {
        SessionEvent::PermissionRequested {
            request_id,
            tool,
            summary,
            ..
        } => {
            // With a comment, since a bare No would end the run's turn: the agent goes on.
            let denied = PermissionDecision::deny_with(NOBODY_APPROVES);
            let _ = session.respond(request_id, denied);
            asks.permissions.push(EvalPermission {
                agent: event.agent_id,
                tool,
                summary,
                decision: "denied".into(),
            });
        }
        SessionEvent::QuestionsAsked {
            request_id,
            questions,
        } => {
            let _ = session.answer(request_id, vec![String::new(); questions.len()]);
            asks.questions.push(EvalQuestion {
                agent: event.agent_id,
                questions: questions.iter().map(|q| q.question.clone()).collect(),
                answered_with: "the recommended answers".into(),
            });
        }
        _ => {}
    }
}

/// Whether `event` ends the run (as [`EvalRun::observe`] records it).
fn ends_the_run(event: &AgentEvent) -> bool {
    match event.event {
        SessionEvent::Paused { .. } => true,
        SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. } => {
            event.agent_id == ROOT_AGENT
        }
        _ => false,
    }
}

impl HarnessWatch for EvalRun {
    fn turn(&self, turn: &HarnessTurn) {
        if let Some(record) = self
            .harness
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            record.turn = Some(turn.clone());
        }
    }

    fn labelled(&self, text: &str) {
        self.secrets().note(text);
    }
}

#[cfg(test)]
mod tests {
    use imperium_protocol::session::TokenUsage;

    use super::*;

    fn run() -> EvalRun {
        EvalRun {
            record: Shared::default(),
            replay: None,
            variant: Arc::new(EvalVariant::default()),
            asks: Mutex::default(),
            progress: Mutex::default(),
            ephemeral_env: Mutex::default(),
            sandbox: EvalSandboxMode::Auto,
            sandbox_options: EvalSandboxOptions::default(),
            throwaway: Mutex::default(),
            harness: Mutex::default(),
            subagent_harness: Mutex::default(),
            secrets: Mutex::default(),
            suite: scored_suite::Slot::default(),
        }
    }

    fn event(agent: &str, event: SessionEvent) -> AgentEvent {
        AgentEvent {
            agent_id: agent.into(),
            event,
        }
    }

    /// The daemon keeps how the root's turn ended itself, so a client that missed the
    /// notification can still ask.
    #[test]
    fn the_end_of_the_root_turn_is_recorded_from_the_sessions_events() {
        let run = run();
        run.observe(&event(
            "t1",
            SessionEvent::TurnFailed {
                message: "a subagent".into(),
                stopped: None,
                reason: None,
            },
        ));
        assert!(run.result("/w").ended.is_none());
        run.observe(&event(
            "root",
            SessionEvent::TurnCompleted {
                usage: TokenUsage::default(),
                cost_usd: None,
                steps: 2,
                no_file_changed: false,
            },
        ));
        run.observe(&event(
            "root",
            SessionEvent::TurnFailed {
                message: "later".into(),
                stopped: None,
                reason: None,
            },
        ));
        let ended = run.result("/w").ended.unwrap();
        assert_eq!((ended.reason.as_str(), ended.message), ("completed", None));
    }

    #[test]
    fn no_sandbox_is_available_and_require_is_refused_with_its_exit_reason() {
        if throwaway::backend(None).is_ok_and(|(backend, _)| backend.probe().is_available()) {
            // This machine has a backend: the refusal is covered by `throwaway`'s own tests.
            return;
        }
        let status = run().result("/w").sandbox.unwrap();
        assert!(!status.available);
        assert!(status.reason.is_some());
        let options = |mode: &str| -> EvalOptions {
            serde_json::from_value(serde_json::json!({
                "model": {"base_url": "http://127.0.0.1:1/v1", "model_id": "m"},
                "sandbox": mode,
            }))
            .unwrap()
        };
        assert!(sandbox_refusal(&options("auto"), None).is_none());
        assert!(sandbox_refusal(&options("none"), None).is_none());
        let refused = sandbox_refusal(&options("require"), None).unwrap();
        let data = refused.data.unwrap();
        assert_eq!(data["exit_reason"], "sandbox_unavailable");
        assert_eq!(data["sandbox"]["available"], false);
        assert_eq!(data["sandbox"]["mode"], "require");
    }

    /// With secrets on: what a harness's request carried that is labelled leaves the daemon only
    /// as its `k_redact` digest, in the first request, the last one and the reply.
    #[test]
    fn labelled_values_are_shown_in_the_result_by_their_digest() {
        let run = run();
        let key = [5; 32];
        run.secrets().key = Some(key);
        let sent = |text: &str| imperium_protocol::methods::EvalRequest {
            system_prompt: "You are Imperium, a coding agent".into(),
            messages: vec![serde_json::json!({"role": "user", "content": text})],
            tools: Vec::new(),
        };
        {
            let mut record = record::lock(&run.record);
            record.first_root = Some(sent("the first secret"));
            record.last_root = Some(sent("the last secret"));
            record.last_reply =
                Some(serde_json::json!({"role": "assistant", "content": "I read it"}));
        }
        HarnessWatch::labelled(&run, "the first secret");
        HarnessWatch::labelled(&run, "the last secret");
        let result = run.result("/w");
        let digest = |text: &str| imperium_engine::ratio::redacted(&key, text);
        let first = result.first_request.unwrap();
        assert_eq!(first.messages[0]["content"], digest("the first secret"));
        let last = result.last_request.unwrap();
        assert_eq!(last.messages[0]["content"], digest("the last secret"));
        assert_eq!(result.last_reply.unwrap()["content"], digest("I read it"));
    }

    #[test]
    fn a_run_refuses_an_allow_rule_it_cannot_use() {
        assert!(super::run_allows(&["Bash(cargo test)".to_string()]).is_ok());
        assert!(super::run_allows(&["Bash(".to_string()]).is_err());
    }

    #[test]
    fn an_evaluation_is_held_to_the_default_permission_mode() {
        for (asked, held, lowered) in [
            (None, PermissionMode::DontAsk, false),
            (Some("plan"), PermissionMode::Plan, false),
            (Some("ask"), PermissionMode::Ask, false),
            (Some("default"), PermissionMode::DontAsk, false),
            (Some("accept_edits"), PermissionMode::DontAsk, true),
            (Some("full"), PermissionMode::DontAsk, true),
        ] {
            let options: EvalOptions = serde_json::from_value(serde_json::json!({
                "model": {"base_url": "http://127.0.0.1:1/v1", "model_id": "m"},
                "permission_mode": asked,
            }))
            .unwrap();
            let prepared = Prepared::new(&options, false).unwrap();
            assert_eq!(prepared.permission_mode, held, "{asked:?}");
            let warnings = record::lock(&prepared.run.record).warnings.clone();
            assert_eq!(!warnings.is_empty(), lowered, "{asked:?}: {warnings:?}");
        }
    }

    #[test]
    fn a_deadline_ends_the_run_once() {
        let run = run();
        run.mark_timeout();
        run.observe(&event(
            "root",
            SessionEvent::TurnFailed {
                message: "stopped".into(),
                stopped: None,
                reason: None,
            },
        ));
        assert_eq!(run.result("/w").ended.unwrap().reason, "timeout");
    }
}
