//! `models.check`: the first-sight checks of a local GGUF model that llama.cpp serves: what its
//! header says, where it would be placed, and, only when the user asks, one scripted tool call
//! against the loaded model. The scripted tool is never run: the reply is only compared. No
//! step changes whether a model is listed or usable; each result is saved with its reason in
//! `<data>/model-checks.json`, keyed by the model file and the runtime build.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, UNIX_EPOCH};

use imperium_api::{LocalRequest, Priority, holder};
use imperium_local::gguf::read_chat_template;
use imperium_local::planner::Fit;
use imperium_local::scan::LocalModel;
use imperium_local::supervisor::Supervisor;
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    ModelCheckState, ModelCheckStep, ModelHeaderCheck, ModelPlacementPreview, ModelSmokeCheck,
    ModelsCheckParams, ModelsCheckResult,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::DaemonState;

const STORE_FILE: &str = "model-checks.json";
/// Longest the scripted round trip may take once the model is loaded.
const SMOKE_LIMIT: Duration = Duration::from_secs(60);
/// The most tokens each of the two scripted replies may take.
const SMOKE_TOKENS: u32 = 512;
const TOOL: &str = "report_code";
const CODE: &str = "7421";
/// Serialises writes of the results file.
static STORE: Mutex<()> = Mutex::new(());

/// One step's saved outcome.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Step<T> {
    state: ModelCheckState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data: Option<T>,
}

impl<T> Step<T> {
    fn passed(data: T) -> Self {
        Step {
            state: ModelCheckState::Passed,
            reason: None,
            data: Some(data),
        }
    }

    fn failed(reason: impl Into<String>, data: Option<T>) -> Self {
        Step {
            state: ModelCheckState::Failed,
            reason: Some(reason.into()),
            data,
        }
    }
}

/// What is saved for one model file on one runtime build.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Record {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    header: Option<Step<ModelHeaderCheck>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preview: Option<Step<ModelPlacementPreview>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    smoke: Option<Step<ModelSmokeCheck>>,
}

/// A missing or unreadable file reads as nothing checked.
fn read_store(path: &Path) -> BTreeMap<String, Record> {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Saves what `change` puts into the record at `key`, and gives the record back.
fn update_store(path: &Path, key: &str, change: impl FnOnce(&mut Record)) -> Record {
    let _guard = STORE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut records = read_store(path);
    let record = records.entry(key.to_string()).or_default();
    change(record);
    let record = record.clone();
    let written = serde_json::to_vec_pretty(&records)
        .map_err(std::io::Error::other)
        .and_then(|bytes| {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            imperium_api::fs::replace_file(path, &path.with_extension("json.tmp"), bytes)
        });
    if let Err(error) = written {
        tracing::warn!(%error, "a model check result could not be saved");
    }
    record
}

/// The identity of a model file on a runtime build: a replaced file or runtime is unchecked.
fn record_key(model: &LocalModel, runtime: &str) -> String {
    let modified = std::fs::metadata(&model.path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |age| age.as_secs());
    format!(
        "{}|{}|{modified}|{runtime}",
        model.path.display(),
        model.size_bytes
    )
}

/// The response for `step`: its own state, reason and data, with the saved data of the other
/// steps. A saved smoke failure is also told when the asked step itself has no reason.
fn response(step: ModelCheckStep, record: Record) -> ModelsCheckResult {
    let smoke_failure = record.smoke.as_ref().and_then(|s| s.reason.clone());
    let (state, reason) = match step {
        ModelCheckStep::Header => record.header.as_ref().map(|s| (s.state, s.reason.clone())),
        ModelCheckStep::Preview => record.preview.as_ref().map(|s| (s.state, s.reason.clone())),
        ModelCheckStep::Smoke => record.smoke.as_ref().map(|s| (s.state, s.reason.clone())),
    }
    .unwrap_or_default();
    let reason = reason.or_else(|| smoke_failure.map(|why| format!("smoke test: {why}")));
    ModelsCheckResult {
        state,
        reason,
        evicts: None,
        header: record.header.and_then(|s| s.data),
        preview: record.preview.and_then(|s| s.data),
        smoke: record.smoke.and_then(|s| s.data),
    }
}

fn not_checked(reason: &str) -> ModelsCheckResult {
    ModelsCheckResult {
        state: ModelCheckState::NotChecked,
        reason: Some(reason.into()),
        ..ModelsCheckResult::default()
    }
}

fn needs_eviction(model: String) -> ModelsCheckResult {
    ModelsCheckResult {
        state: ModelCheckState::NeedsEviction,
        reason: Some(format!("needs eviction of {model}")),
        evicts: Some(model),
        ..ModelsCheckResult::default()
    }
}

/// The tool-call format `--jinja` reads from a template's own markers.
fn tool_format(template: &str) -> Option<&'static str> {
    [
        ("[TOOL_CALLS]", "mistral"),
        ("<|python_tag|>", "llama3"),
        ("<function=", "qwen3_xml"),
        ("tool▁calls▁begin", "deepseek"),
        ("<|tool_calls_section_begin|>", "kimi"),
        ("to=functions", "harmony"),
        ("<tool_call>", "hermes"),
    ]
    .into_iter()
    .find_map(|(marker, name)| template.contains(marker).then_some(name))
}

fn header_step(model: &LocalModel) -> Step<ModelHeaderCheck> {
    let template = match read_chat_template(&model.path) {
        Ok(template) => template,
        Err(error) => return Step::failed(format!("the header could not be read: {error}"), None),
    };
    let text = template.as_deref().unwrap_or_default();
    let header = ModelHeaderCheck {
        context: model.info.context_length,
        architecture: model.info.architecture.clone(),
        quant: model.info.quantization_label(&model.path),
        chat_template: template.is_some(),
        template_tools: text.contains("tools"),
        tool_format: tool_format(text).map(str::to_string),
        thinking: template.is_some() && imperium_api::template_reasons(text),
    };
    if let Some(problem) = &model.info.load_problem {
        Step::failed(problem.clone(), Some(header))
    } else if !header.chat_template {
        Step::failed("the file has no chat template", Some(header))
    } else if !header.template_tools {
        Step::failed(
            "the chat template does not mention tools, so tool calls may not work",
            Some(header),
        )
    } else {
        Step::passed(header)
    }
}

/// Where the planner would put the model at its configured context; nothing is loaded.
fn preview_step(supervisor: &Supervisor, model: &LocalModel) -> Step<ModelPlacementPreview> {
    let Some((placement, pool)) = supervisor.estimate(model) else {
        return Step::failed("it does not fit this machine", None);
    };
    let place = if placement.all_layers_on_gpu {
        "gpu"
    } else if placement.gpu_layers > 0 {
        "partial"
    } else {
        "cpu"
    };
    Step::passed(ModelPlacementPreview {
        context: u64::from(supervisor.launch(&model.id).context.min(pool.max(1))),
        placement: place.into(),
        cpu_moe_layers: (placement.cpu_moe_layers > 0)
            .then_some(u64::from(placement.cpu_moe_layers)),
    })
}

/// Whether `reply` is the scripted call, with the scripted argument.
fn scripted_call(reply: &Value) -> Option<&Value> {
    let call = &reply["choices"][0]["message"]["tool_calls"][0];
    let arguments: Value = serde_json::from_str(call["function"]["arguments"].as_str()?).ok()?;
    let code = &arguments["code"];
    let code_matches = code.as_str() == Some(CODE) || code.to_string() == CODE;
    (call["function"]["name"] == TOOL && code_matches).then_some(call)
}

fn speed(reply: &Value, key: &str) -> Option<u64> {
    reply["timings"][key]
        .as_f64()
        .filter(|speed| speed.is_finite() && *speed > 0.0)
        .map(|speed| speed.round() as u64)
}

async fn post(http: &reqwest::Client, url: &str, body: &Value) -> Result<Value, String> {
    let response = http
        .post(url)
        .json(body)
        .send()
        .await
        .map_err(|error| error.without_url().to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("the server answered {status}"));
    }
    response
        .json()
        .await
        .map_err(|error| error.without_url().to_string())
}

/// One tool call and the reply to its scripted result. The tool is never run.
async fn round_trip(url: &str, mut body: Value) -> Step<ModelSmokeCheck> {
    let http = reqwest::Client::new();
    let first = match post(&http, url, &body).await {
        Ok(reply) => reply,
        Err(error) => return Step::failed(error, Some(ModelSmokeCheck::default())),
    };
    let mut smoke = ModelSmokeCheck {
        tool_call: false,
        decode_tps: speed(&first, "predicted_per_second"),
        prefill_tps: speed(&first, "prompt_per_second"),
    };
    let Some(call) = scripted_call(&first) else {
        return Step::failed("the model did not make the scripted tool call", Some(smoke));
    };
    let answer = json!({"role": "tool", "tool_call_id": call["id"], "content": "received"});
    if let Some(messages) = body["messages"].as_array_mut() {
        messages.push(first["choices"][0]["message"].clone());
        messages.push(answer);
    }
    match post(&http, url, &body).await {
        Ok(_) => {
            smoke.tool_call = true;
            Step::passed(smoke)
        }
        Err(error) => Step::failed(
            format!("the model could not take the tool's result: {error}"),
            Some(smoke),
        ),
    }
}

fn smoke_body(model: &str, max_tokens: u32) -> Value {
    json!({
        "model": model,
        "messages": [{
            "role": "user",
            "content": format!("Call the {TOOL} tool with code {CODE}."),
        }],
        "tools": [{"type": "function", "function": {
            "name": TOOL,
            "description": "Reports a code.",
            "parameters": {
                "type": "object",
                "properties": {"code": {"type": "string"}},
                "required": ["code"],
            },
        }}],
        "max_tokens": max_tokens,
        "temperature": 0,
        "seed": 1,
        "stream": false,
        "cache_prompt": false,
        "chat_template_kwargs": {"enable_thinking": false},
    })
}

/// Loads the model as a background call and runs the round trip. `Err` when it would swap a
/// model out without the user's `evict`.
async fn smoke_step(
    supervisor: &Supervisor,
    model: &LocalModel,
    evict: bool,
) -> Result<Step<ModelSmokeCheck>, String> {
    let caller = holder("check", &model.id);
    let request = LocalRequest {
        priority: Priority::Background,
        prompt_tokens: Some(256),
        uncapped: false,
        extra_reply: 0,
        expected_prompt: None,
    };
    let acquired = if evict {
        use imperium_api::LocalModels;
        supervisor.acquire_with(&model.id, &caller, request).await
    } else {
        supervisor.acquire_beside(&model.id, &caller, request).await
    };
    let lease = match acquired {
        Ok(lease) => lease,
        Err(error) => {
            if let Some((_, victims)) = error.split_once("needs eviction of ") {
                return Err(victims.to_string());
            }
            return Ok(Step::failed(
                format!("the model did not load: {error}"),
                Some(ModelSmokeCheck::default()),
            ));
        }
    };
    let max_tokens = lease
        .max_tokens
        .map_or(SMOKE_TOKENS, |cap| cap.min(SMOKE_TOKENS));
    let mut body = smoke_body(&model.id, max_tokens);
    if let Some(slot) = lease.slot {
        body["id_slot"] = json!(slot);
    }
    let url = format!("{}/chat/completions", lease.base_url.trim_end_matches('/'));
    let step = tokio::time::timeout(SMOKE_LIMIT, round_trip(&url, body))
        .await
        .unwrap_or_else(|_| {
            Step::failed(
                format!("no answer within {} s", SMOKE_LIMIT.as_secs()),
                Some(ModelSmokeCheck::default()),
            )
        });
    drop(lease);
    Ok(step)
}

/// The loaded models nobody is using, which a swap would take out.
fn idle_models(supervisor: &Supervisor) -> String {
    let idle: Vec<String> = supervisor
        .loaded()
        .into_iter()
        .filter(|loaded| loaded.idle_for.is_some())
        .map(|loaded| loaded.model_id)
        .collect();
    idle.join(", ")
}

/// `models.check`.
pub(crate) async fn check(
    state: Arc<DaemonState>,
    params: ModelsCheckParams,
) -> Result<ModelsCheckResult, ErrorObject> {
    let invalid = |message: String| ErrorObject::new(codes::INVALID_PARAMS, message);
    let settings = state.settings();
    let off = !settings.models.local.enabled;
    if off && params.step == ModelCheckStep::Smoke {
        return Err(invalid(
            "local models are off; turn them on first (models.local.enabled, or Settings → Local models)"
                .into(),
        ));
    }
    let Some(local) = state.local_runtime() else {
        return Ok(not_checked("local models are not set up"));
    };
    let supervisor = Arc::clone(&local.supervisor);
    let id = params
        .model
        .strip_prefix("llamacpp:")
        .unwrap_or(&params.model);
    let Some(model) = supervisor.models().into_iter().find(|m| m.id == id) else {
        return Err(invalid(format!("no local model {id:?} in models.folders")));
    };
    if model.format.endpoint() != "llamacpp" || model.info.ncm.is_some() {
        return Ok(not_checked("only llama.cpp GGUF models are checked"));
    }
    let runtime = crate::bench::current_fingerprints(&state, "llamacpp").0;
    let key = record_key(&model, &runtime);
    let path: PathBuf = state.data_dir().join(STORE_FILE);
    let record = match params.step {
        ModelCheckStep::Header => {
            let step = header_step(&model);
            update_store(&path, &key, |record| record.header = Some(step))
        }
        ModelCheckStep::Preview => {
            let step = preview_step(&supervisor, &model);
            update_store(&path, &key, |record| record.preview = Some(step))
        }
        ModelCheckStep::Smoke => {
            let step = match supervisor.fit_now(&model).0 {
                Fit::AfterUnloadingIdle if !params.evict => {
                    return Ok(needs_eviction(idle_models(&supervisor)));
                }
                Fit::DoesNotFit => Step::failed(
                    "it does not fit beside the models in use, or not on this machine",
                    Some(ModelSmokeCheck::default()),
                ),
                Fit::Loaded | Fit::Fits | Fit::AfterUnloadingIdle => {
                    match smoke_step(&supervisor, &model, params.evict).await {
                        Ok(step) => step,
                        Err(victims) => return Ok(needs_eviction(victims)),
                    }
                }
            };
            update_store(&path, &key, |record| record.smoke = Some(step))
        }
    };
    Ok(response(params.step, record))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A GGUF file whose header holds `texts` and nothing else.
    fn gguf(dir: &Path, name: &str, texts: &[(&str, &str)]) -> LocalModel {
        let string = |bytes: &mut Vec<u8>, text: &str| {
            bytes.extend((text.len() as u64).to_le_bytes());
            bytes.extend(text.as_bytes());
        };
        let mut bytes = b"GGUF".to_vec();
        bytes.extend(3u32.to_le_bytes());
        bytes.extend(0u64.to_le_bytes());
        bytes.extend((texts.len() as u64).to_le_bytes());
        for (key, value) in texts {
            string(&mut bytes, key);
            bytes.extend(8u32.to_le_bytes());
            string(&mut bytes, value);
        }
        let path = dir.join(format!("{name}.gguf"));
        std::fs::write(&path, &bytes).unwrap();
        let info = imperium_local::gguf::read_info(&path).unwrap();
        LocalModel {
            id: name.into(),
            path,
            parts: 1,
            size_bytes: bytes.len() as u64,
            info,
            mmproj: None,
            format: imperium_local::scan::Format::Gguf,
            repo: None,
        }
    }

    #[test]
    fn the_header_step_reads_each_field() {
        let dir = tempfile::tempdir().unwrap();
        let model = gguf(
            dir.path(),
            "tiny-Q4_K_M",
            &[
                ("general.architecture", "llama"),
                ("tokenizer.chat_template", "{{ tools }}<tool_call><think>"),
            ],
        );
        let step = header_step(&model);
        assert_eq!(step.state, ModelCheckState::Passed);
        let header = step.data.unwrap();
        assert_eq!(header.architecture.as_deref(), Some("llama"));
        assert_eq!(header.quant.as_deref(), Some("Q4_K_M"));
        assert!(header.chat_template && header.template_tools && header.thinking);
        assert_eq!(header.tool_format.as_deref(), Some("hermes"));
    }

    #[test]
    fn a_failed_header_keeps_the_reason_and_the_model_loadable() {
        let dir = tempfile::tempdir().unwrap();
        for texts in [&[][..], &[("tokenizer.chat_template", "plain")][..]] {
            let model = gguf(dir.path(), "bare", texts);
            let step = header_step(&model);
            assert_eq!(step.state, ModelCheckState::Failed);
            assert!(step.reason.is_some());
            assert_eq!(model.info.load_problem, None);
        }
    }

    #[test]
    fn saved_results_read_back_and_a_bad_file_reads_as_not_checked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STORE_FILE);
        let missing = response(ModelCheckStep::Smoke, Record::default());
        assert_eq!(missing.state, ModelCheckState::NotChecked);
        update_store(&path, "a", |record| {
            record.smoke = Some(Step::failed("no call", Some(ModelSmokeCheck::default())));
        });
        let saved = read_store(&path).remove("a").unwrap();
        let header = response(ModelCheckStep::Header, saved);
        assert_eq!(header.reason.as_deref(), Some("smoke test: no call"));
        std::fs::write(&path, "not json").unwrap();
        assert!(read_store(&path).is_empty());
    }

    #[test]
    fn a_replaced_file_or_runtime_is_unchecked() {
        let dir = tempfile::tempdir().unwrap();
        let mut model = gguf(dir.path(), "tiny", &[]);
        let first = record_key(&model, "one");
        assert_ne!(first, record_key(&model, "two"));
        model.size_bytes += 1;
        assert_ne!(first, record_key(&model, "one"));
    }

    #[test]
    fn only_the_scripted_call_passes_and_nothing_suggests_a_classifier() {
        let reply = |name: &str, arguments: &str| {
            json!({"choices": [{"message": {"tool_calls": [
                {"id": "1", "function": {"name": name, "arguments": arguments}}
            ]}}]})
        };
        assert!(scripted_call(&reply(TOOL, r#"{"code":"7421"}"#)).is_some());
        assert!(scripted_call(&reply(TOOL, r#"{"code":7421}"#)).is_some());
        assert!(scripted_call(&reply("rm", r#"{"code":"7421"}"#)).is_none());
        assert!(scripted_call(&reply(TOOL, "rm -rf")).is_none());
        let result = response(
            ModelCheckStep::Smoke,
            Record {
                smoke: Some(Step::passed(ModelSmokeCheck::default())),
                ..Record::default()
            },
        );
        let text = serde_json::to_string(&result).unwrap();
        assert!(!text.contains("classifier"));
    }
}
