//! Memory consolidation in the daemon (MG/8): the job of [`imperium_memory::consolidate`] run on
//! the user's own request (`memory.consolidate`) or on the `memory.consolidate` cadence. Nothing
//! it proposes is written to memory: each proposal waits as an overlay named [`PROPOSALS`] until
//! the user applies or drops it, as a branch's changes do.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use imperium_api::{ChatMessage, LocalRequest, Priority, Usage};
use imperium_config::{MemoryCloud, MemoryConsolidate};
use imperium_engine::{ChatClients, ChatRequest, Endpoint, ResolvedModel};
use imperium_memory::consolidate::{self, Reach};
use imperium_memory::policy::Cloud;
use imperium_protocol::methods::MemoryConsolidateResult;

use crate::state::DaemonState;

/// The overlay the proposals wait in, named to `memory.overlay_list` as a session id.
pub(crate) const PROPOSALS: &str = "consolidation";
const REPLY_TOKENS: u32 = 2048;
/// How often the cadence is looked at.
const CHECK: Duration = Duration::from_secs(60 * 60);
const DAY: u64 = 24 * 60 * 60;

/// Runs consolidation once. `unattended` is a run nobody asked for just now: it never loads a
/// local model.
pub(crate) async fn run(
    state: Arc<DaemonState>,
    unattended: bool,
) -> Result<MemoryConsolidateResult, String> {
    let settings = state.settings().memory.clone();
    if !settings.enabled {
        return Err("memory is turned off (memory.enabled)".to_string());
    }
    let model = state
        .resolve_usable_model(None)
        .map_err(|error| error.to_string())?;
    let reach = Reach {
        off_machine: !model.local,
        cloud: match settings.cloud {
            MemoryCloud::Allow => Cloud::Allow,
            MemoryCloud::IndexOnly => Cloud::IndexOnly,
            MemoryCloud::Deny => Cloud::Deny,
        },
    };
    let runtime = tokio::runtime::Handle::current();
    // The name this run's calls count under against the per-session Cloud cap.
    let cap_session = format!("{PROPOSALS}:{}", imperium_api::time::unix_ms());
    tokio::task::spawn_blocking(move || {
        // A branch of memory: what the job writes lands in the overlay, not in memory.
        let (store, _) =
            imperium_memory::overlay::branch(state.paths().data_dir(), PROPOSALS, None);
        let done = consolidate::run(
            &store,
            true,
            reach,
            |prompt| runtime.block_on(complete(&state, &model, prompt, unattended, &cap_session)),
            |_| true,
        )
        .map_err(|error| error.to_string())?;
        Ok(MemoryConsolidateResult {
            calls: u32::try_from(done.calls).unwrap_or(u32::MAX),
            applied: done.applied,
            declined: done.declined,
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

/// One reply to `prompt`, with no tools, booked and budgeted like any other call.
async fn complete(
    state: &DaemonState,
    model: &ResolvedModel,
    prompt: &str,
    unattended: bool,
    cap_session: &str,
) -> Result<String, String> {
    if !model.local && !crate::budgets::stops_for(state, None, Some(&model.spec)).is_empty() {
        return Err("a budget is used up".to_string());
    }
    let holder = format!("{PROPOSALS}:memory");
    let (endpoint, lease) = if model.local {
        let local = state
            .local_models_handle()
            .ok_or("the local runtime is off")?;
        let request = LocalRequest {
            priority: Priority::Background,
            prompt_tokens: u32::try_from(prompt.len() / 3).ok(),
            uncapped: false,
            extra_reply: 0,
            expected_prompt: None,
        };
        let lease = if unattended {
            local
                .acquire_loaded(&model.model, &holder, request)
                .await
                .map_err(|error| error.to_string())?
        } else {
            local
                .acquire_with(&model.model, &holder, request)
                .await
                .map_err(|error| error.to_string())?
        };
        let endpoint = Endpoint {
            base_url: lease.base_url.clone(),
            api_key: None,
        };
        (endpoint, Some(lease))
    } else {
        (model.endpoint.clone(), None)
    };
    let mut client = ChatClients::default()
        .build(&model.kind, &reqwest::Client::new(), endpoint)
        .ok_or("no client for this kind of model")?;
    // A hosted model is sent no stored secret, as in every other call to one.
    if !model.local {
        let secrets = crate::export::redaction::SessionSecrets {
            state: state.me.clone(),
            session_id: PROPOSALS.to_string(),
        };
        client = imperium_engine::hosted_client(client, &model.spec, Arc::new(secrets), None);
    }
    let messages = [ChatMessage::user(prompt.to_string())];
    let max_tokens = lease
        .as_ref()
        .and_then(|lease| lease.max_tokens)
        .map_or(REPLY_TOKENS, |cap| cap.min(REPLY_TOKENS));
    // Held against the Imperium Cloud caps like any other call, which also blocks it when the
    // limits cannot be read. The per-session cap counts this run alone.
    let held = crate::cloud::caps::reserve(
        state,
        cap_session,
        &model.spec,
        serde_json::to_vec(&messages).map_or(0, |body| body.len() as u64 / 2),
        Some(max_tokens),
    )?;
    let request = ChatRequest {
        model: &model.model,
        messages: &messages,
        tools: &[],
        slot: lease.as_ref().and_then(|lease| lease.slot),
        max_tokens: held.max_tokens.or(Some(max_tokens)),
        effort: None,
    };
    let seam = imperium_models::RequestSeam {
        thinking_off: model.local,
        ..imperium_models::RequestSeam::default()
    };
    let completion = client
        .stream_seam(request, &seam, &mut |_| {})
        .await
        .map(|sent| sent.completion);
    if let Some(hold) = held.hold {
        let charged = match &completion {
            Ok(done) => done.usage.and_then(|usage| usage.charged),
            Err(error) => error.charged(),
        };
        crate::cloud::caps::release(state, hold, charged.map(|charged| charged.micro));
    }
    drop(lease);
    if !model.local {
        let (usage, unknown) = match &completion {
            Ok(done) => (done.usage.unwrap_or_default(), false),
            Err(error) => (
                Usage {
                    charged: error.charged(),
                    ..Usage::default()
                },
                error.cost_unknown(),
            ),
        };
        if usage.charged.is_some() || unknown || usage.prompt_tokens > 0 {
            crate::budgets::record(
                state,
                &crate::budgets::CallUsage {
                    environment_id: None,
                    source: state.budgets().source_of(PROPOSALS),
                    spec: model.spec.clone(),
                    agent_id: None,
                    unattended: true,
                    tokens: usage.prompt_tokens.saturating_add(usage.completion_tokens),
                    cost_usd: usage.cost(model.pricing.as_ref()),
                    currency: usage.charged.map(|c| c.currency.code().to_string()),
                },
                None,
            );
        }
    }
    completion
        .map(|done| done.text)
        .map_err(|error| error.to_string())
}

/// Whether the cadence is due, `last` and `now` in seconds since 1970.
fn due(cadence: MemoryConsolidate, last: u64, now: u64) -> bool {
    let days = match cadence {
        MemoryConsolidate::Off => return false,
        MemoryConsolidate::Weekly => 7,
        MemoryConsolidate::Monthly => 30,
    };
    now.saturating_sub(last) >= days * DAY
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Records a run's start, so a failing run waits for the next period like any other.
fn stamp(file: &Path, at: u64) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(file, at.to_string())
}

impl DaemonState {
    /// Consolidates memory on the `memory.consolidate` cadence; off (the default) does nothing.
    /// Call once.
    pub fn start_memory_consolidation(self: &Arc<Self>) {
        let state = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(CHECK).await;
                let Some(state) = state.upgrade() else { return };
                let (enabled, cadence) = {
                    let settings = state.settings();
                    (settings.memory.enabled, settings.memory.consolidate)
                };
                if !enabled {
                    continue;
                }
                let file = state.paths().data_dir().join("memory").join("consolidated");
                let last = std::fs::read_to_string(&file)
                    .ok()
                    .and_then(|text| text.trim().parse().ok())
                    .unwrap_or(0);
                let at = now();
                if !due(cadence, last, at) {
                    continue;
                }
                if let Err(error) = stamp(&file, at) {
                    tracing::warn!(%error, "memory consolidation is off: its time cannot be kept");
                    continue;
                }
                match run(state, true).await {
                    Ok(done) => tracing::info!(
                        proposals = done.applied.len(),
                        "memory consolidation proposals wait for the user"
                    ),
                    Err(error) => tracing::info!(%error, "memory consolidation did not run"),
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_run_holds_its_call_once_and_has_its_own_session_cap() {
        let app = axum::Router::new().route(
            "/v1/chat/completions",
            axum::routing::post(|| async {
                (
                    [("content-type", "text/event-stream")],
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n",
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let home = tempfile::tempdir().unwrap();
        let secrets = std::sync::Arc::new(imperium_config::MemorySecrets::new());
        let state = crate::cloud::caps::tests::daemon(home.path(), &secrets);
        // Room for one call's worst case, not for two.
        crate::cloud::caps::tests::cap_each_session(&state, i64::from(REPLY_TOKENS) * 3 / 2);
        let model = ResolvedModel {
            spec: "imperium:a/b".into(),
            endpoint: Endpoint {
                base_url,
                api_key: None,
            },
            model: "a/b".into(),
            local: false,
            context_window: None,
            kind: "openai".into(),
            reasoning: None,
            pricing: None,
        };
        for run in ["consolidation:1", "consolidation:2"] {
            let answer = complete(&state, &model, "note", false, run).await;
            assert_eq!(answer.as_deref(), Ok("ok"), "{run}");
        }
        // A cap with no room left refuses the call before anything is sent.
        crate::cloud::caps::tests::cap_each_session(&state, 0);
        let refused = complete(&state, &model, "note", false, "consolidation:3").await;
        assert!(refused.is_err_and(|why| why.contains("cap")));
    }

    #[test]
    fn the_cadence_decides_when_a_run_is_due_and_off_never_is() {
        assert!(!due(MemoryConsolidate::Off, 0, u64::MAX));
        assert!(!due(MemoryConsolidate::Weekly, 100 * DAY, 106 * DAY));
        assert!(due(MemoryConsolidate::Weekly, 100 * DAY, 107 * DAY));
        assert!(!due(MemoryConsolidate::Monthly, 100 * DAY, 129 * DAY));
        assert!(due(MemoryConsolidate::Monthly, 100 * DAY, 130 * DAY));
    }

    /// A hosted endpoint that keeps the one request it gets and refuses it.
    fn stub() -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{Read as _, Write as _};

        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let (sent, got) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut part = [0u8; 4096];
            loop {
                let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let length = head
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if body.len() >= length {
                        break;
                    }
                }
                let read = socket.read(&mut part).unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&part[..read]);
            }
            let _ = sent.send(String::from_utf8_lossy(&request).into_owned());
            let _ = socket.write_all(
                b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            );
        });
        (url, got)
    }

    #[tokio::test]
    async fn a_hosted_consolidation_request_holds_no_stored_secret() {
        use imperium_config::{MemorySecrets, SecretStore as _};

        let (url, got) = stub();
        let settings = imperium_config::Config::from_layers([
            imperium_config::Layer::defaults(),
            imperium_config::Layer::new(
                imperium_config::Source::User("test".into()),
                format!("[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{url}\"\n")
                    .parse()
                    .unwrap(),
            ),
        ])
        .settings()
        .unwrap();
        let secrets = MemorySecrets::new();
        secrets
            .store(&"github.token".parse().unwrap(), "plainlookingvalue1")
            .unwrap();
        let home = tempfile::tempdir().unwrap();
        let paths = imperium_config::Paths::under(home.path());
        let state = DaemonState::with_secrets(paths, settings, None, Arc::new(secrets));
        let model = state.resolve_usable_model(None).unwrap();
        assert!(!model.local);

        let prompt = "the deploy word is plainlookingvalue1";
        assert!(complete(&state, &model, prompt, false, "s").await.is_err());

        let request = got.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(request.contains("the deploy word is"), "{request}");
        assert!(!request.contains("plainlookingvalue1"), "{request}");
    }
}
