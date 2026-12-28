//! The hard local caps on Imperium Cloud spending: the signed `<data>/cloud/limits.json` and the
//! ledger of what was charged and what is held for calls in flight (`<data>/cloud/spend.json`).
//!
//! Every amount is in micro units of the account's currency, the currency of the catalogue's
//! prices and of the gateway's charges.

use std::path::PathBuf;

use imperium_config::CloudSecret;
use imperium_engine::Reservation;
use imperium_protocol::methods::CloudLimits;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{catalogue, cloud_dir, limits_file, lock, read_json, secrets, write_json};
use crate::DaemonState;

/// The reply cap of a request for which neither the caller nor the catalogue gives one.
const FALLBACK_MAX_TOKENS: u32 = 4096;
/// Days a settled amount is remembered, for the cap of a session that lives long.
const KEPT_DAYS: i64 = 400;

/// What a blocked call says to do.
const RESET: &str = "Reset the caps (Imperium Cloud settings, `cloud.set_limits`) to continue.";

/// The caps a confirmed sign-in starts with: 1 per session, 5 a day, 25 a month.
pub(super) fn defaults() -> CloudLimits {
    CloudLimits {
        per_session_micro: Some(1_000_000),
        daily_micro: Some(5_000_000),
        monthly_micro: Some(25_000_000),
        ..CloudLimits::default()
    }
}

#[derive(Serialize, Deserialize)]
struct SignedLimits {
    limits: CloudLimits,
    signature: String,
}

/// HMAC-SHA256 (RFC 2104).
fn hmac(key: &[u8], message: &[u8]) -> String {
    let mut block = [0u8; 64];
    if key.len() > block.len() {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let inner = Sha256::new()
        .chain_update(block.map(|byte| byte ^ 0x36))
        .chain_update(message)
        .finalize();
    let outer = Sha256::new()
        .chain_update(block.map(|byte| byte ^ 0x5c))
        .chain_update(inner)
        .finalize();
    outer.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn signature(key: &str, limits: &CloudLimits) -> Result<String, String> {
    let body = serde_json::to_vec(limits).map_err(|error| error.to_string())?;
    Ok(hmac(key.as_bytes(), &body))
}

/// The caps, when the file is there and signed with this computer's key.
pub(super) fn read(state: &DaemonState) -> Result<CloudLimits, String> {
    let file: SignedLimits = read_json(&limits_file(state))
        .ok_or_else(|| "the local caps file is missing or unsigned".to_string())?;
    let key = secrets(state)
        .load(CloudSecret::LimitsKey)
        .map_err(|_| "the key of the local caps cannot be read".to_string())?
        .ok_or_else(|| "the local caps have no key".to_string())?;
    if signature(&key, &file.limits)? != file.signature {
        return Err("the local caps file does not carry this computer's signature".to_string());
    }
    Ok(file.limits)
}

/// Signs and writes `limits`, making the signing key when there is none.
pub(super) fn write(state: &DaemonState, limits: &CloudLimits) -> Result<(), String> {
    let secrets = secrets(state);
    let stored = secrets
        .load(CloudSecret::LimitsKey)
        .map_err(|error| format!("could not read the key of the caps: {error}"))?;
    let key = match stored {
        Some(key) => key,
        None => {
            let mut bytes = [0u8; 32];
            getrandom::fill(&mut bytes).map_err(|error| error.to_string())?;
            let key: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
            secrets
                .store(CloudSecret::LimitsKey, &key)
                .map_err(|error| format!("could not store the key of the caps: {error}"))?;
            key
        }
    };
    let file = SignedLimits {
        limits: limits.clone(),
        signature: signature(&key, limits)?,
    };
    write_json(&limits_file(state), &file)
}

/// At sign-out: the key and the file go. The spend stays.
pub(super) fn forget(state: &DaemonState) -> Result<(), String> {
    let _ = std::fs::remove_file(limits_file(state));
    let secrets = secrets(state);
    if secrets
        .load(CloudSecret::LimitsKey)
        .map_err(|error| error.to_string())?
        .is_some()
    {
        secrets
            .delete(CloudSecret::LimitsKey)
            .map_err(|error| format!("could not delete the key of the caps: {error}"))?;
    }
    Ok(())
}

/// One amount against the caps: a hold while `id` is not zero, else the settled total of a
/// session's day.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    id: u64,
    session: String,
    /// `YYYY-MM-DD`, local.
    day: String,
    micro: i64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Ledger {
    last_id: u64,
    entries: Vec<Entry>,
}

fn ledger_file(state: &DaemonState) -> PathBuf {
    cloud_dir(state.paths()).join("spend.json")
}

/// The ledger; an empty one when there is no file, an error when the file cannot be read (the
/// spend is then unknown).
fn load(state: &DaemonState) -> Result<Ledger, String> {
    match std::fs::read_to_string(ledger_file(state)) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|_| "the record of Imperium Cloud spending is damaged".to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Ledger::default()),
        Err(error) => Err(format!(
            "the record of Imperium Cloud spending cannot be read: {error}"
        )),
    }
}

/// The most a call can cost: every prompt token at the input price and every reply token at the
/// higher of the output and reasoning prices, rounded up.
fn worst_case(prompt: u64, reply: u64, input: i64, output: i64, reasoning: i64) -> i64 {
    let micro = i128::from(prompt) * i128::from(input.max(0))
        + i128::from(reply) * i128::from(output.max(reasoning).max(0));
    i64::try_from((micro + 999_999) / 1_000_000).unwrap_or(i64::MAX)
}

fn amount(micro: i64) -> String {
    format!("{}.{:02}", micro / 1_000_000, (micro % 1_000_000) / 10_000)
}

/// Holds the worst case of one call of `session_id` to `spec`, or says why it is stopped.
/// Anything but an Imperium Cloud model holds nothing.
pub(crate) fn reserve(
    state: &DaemonState,
    session_id: &str,
    spec: &str,
    prompt_tokens: u64,
    max_tokens: Option<u32>,
) -> Result<Reservation, String> {
    let Some(model) = spec.strip_prefix("imperium:") else {
        return Ok(Reservation::default());
    };
    let limits =
        read(state).map_err(|why| format!("Imperium Cloud calls are blocked: {why}. {RESET}"))?;
    let capped = limits.per_session_micro.is_some()
        || limits.daily_micro.is_some()
        || limits.monthly_micro.is_some();
    let entry = catalogue::cached_entry(state, model);
    let reply = max_tokens
        .or_else(|| {
            let most = entry.as_ref()?.max_output;
            (most > 0).then(|| u32::try_from(most).unwrap_or(u32::MAX))
        })
        .unwrap_or(FALLBACK_MAX_TOKENS);
    let worst = match &entry {
        Some(entry) => {
            let prompt = match entry.context_window {
                0 => prompt_tokens,
                window => prompt_tokens.min(window),
            };
            worst_case(
                prompt,
                u64::from(reply),
                entry.pricing.input_micro_per_mtok,
                entry.pricing.output_micro_per_mtok,
                entry.pricing.reasoning_micro_per_mtok,
            )
        }
        None if capped => {
            return Err(format!(
                "imperium:{model} has no price in the catalogue, so it cannot be held against \
                 the caps. Open the Imperium Cloud model list to fetch the prices."
            ));
        }
        None => 0,
    };

    let today = state.budget_today().format("%Y-%m-%d").to_string();
    let _ledger = lock(&state.cloud().spend);
    let mut ledger = load(state)?;
    let spent = |counts: &dyn Fn(&Entry) -> bool| {
        ledger
            .entries
            .iter()
            .filter(|entry| counts(entry))
            .fold(0i64, |sum, entry| sum.saturating_add(entry.micro))
    };
    let month = &today[..7];
    for (name, cap, used) in [
        (
            "per-session",
            limits.per_session_micro,
            spent(&|entry| entry.session == session_id),
        ),
        (
            "daily",
            limits.daily_micro,
            spent(&|entry| entry.day == today),
        ),
        (
            "monthly",
            limits.monthly_micro,
            spent(&|entry| entry.day.starts_with(month)),
        ),
    ] {
        if let Some(cap) = cap
            && used.saturating_add(worst) > cap
        {
            return Err(format!(
                "The {name} Imperium Cloud cap of {} is reached: {} is spent or held, and this \
                 call could cost up to {}.",
                amount(cap),
                amount(used),
                amount(worst)
            ));
        }
    }
    ledger.last_id += 1;
    let id = ledger.last_id;
    ledger.entries.push(Entry {
        id,
        session: session_id.to_string(),
        day: today,
        micro: worst,
    });
    write_json(&ledger_file(state), &ledger)?;
    Ok(Reservation {
        hold: Some(id),
        max_tokens: Some(reply),
    })
}

/// What the hold `id` holds.
pub(crate) fn held(state: &DaemonState, id: u64) -> i64 {
    let _ledger = lock(&state.cloud().spend);
    load(state)
        .ok()
        .and_then(|ledger| ledger.entries.into_iter().find(|entry| entry.id == id))
        .map_or(0, |entry| entry.micro)
}

/// Settles the hold `id` at the gateway's charge; with no charge known it stays at its worst
/// case.
pub(crate) fn release(state: &DaemonState, id: u64, charged_micro: Option<i64>) {
    let Some(charged) = charged_micro else {
        return;
    };
    let _ledger = lock(&state.cloud().spend);
    let Ok(mut ledger) = load(state) else {
        return;
    };
    let Some(at) = ledger.entries.iter().position(|entry| entry.id == id) else {
        return;
    };
    let mut settled = ledger.entries.swap_remove(at);
    settled.id = 0;
    settled.micro = charged.max(0);
    // API calls hold one at a time under their own names and are summed together.
    if settled.session.starts_with("api:") {
        settled.session = "api".to_string();
    }
    let oldest = (state.budget_today() - chrono::Duration::days(KEPT_DAYS))
        .format("%Y-%m-%d")
        .to_string();
    ledger.entries.retain(|entry| entry.day >= oldest);
    match ledger
        .entries
        .iter_mut()
        .find(|entry| entry.id == 0 && entry.session == settled.session && entry.day == settled.day)
    {
        Some(total) => total.micro = total.micro.saturating_add(settled.micro),
        None => ledger.entries.push(settled),
    }
    if let Err(error) = write_json(&ledger_file(state), &ledger) {
        // The hold stays on disk at its worst case, which errs on the safe side.
        tracing::warn!(%error, "could not record an Imperium Cloud charge");
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    use std::sync::Arc;

    use imperium_config::{MemorySecrets, Paths};

    /// A daemon with one priced model in the cached catalogue: a call of 1000 prompt and 1000
    /// reply tokens can cost 0.002.
    pub(crate) fn daemon(home: &std::path::Path, secrets: &Arc<MemorySecrets>) -> Arc<DaemonState> {
        let paths = Paths::under(home);
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        let settings = imperium_config::load(&paths, None, Vec::new())
            .unwrap()
            .settings()
            .unwrap();
        let cloud = cloud_dir(&paths);
        std::fs::create_dir_all(&cloud).unwrap();
        std::fs::write(
            cloud.join("catalogue.json"),
            serde_json::json!({"fetched_at_ms": 0, "key_hint": "", "models": [{
                "id": "a/b", "object": "model", "created": 0, "owned_by": "a",
                "pricing": {"currency": "AUD", "price_version": "1",
                    "input_micro_per_mtok": 1_000_000, "cached_input_micro_per_mtok": 0,
                    "output_micro_per_mtok": 1_000_000, "reasoning_micro_per_mtok": 1_000_000},
                "context_window": 100_000, "max_output": 1000,
                "capabilities": {"tools": true, "vision": false, "reasoning": false,
                    "prompt_caching": false},
                "data_policy": []
            }]})
            .to_string(),
        )
        .unwrap();
        DaemonState::with_secrets(paths, settings, None, secrets.clone())
    }

    pub(crate) fn cap_each_session(state: &DaemonState, micro: i64) {
        let limits = CloudLimits {
            per_session_micro: Some(micro),
            ..CloudLimits::default()
        };
        write(state, &limits).unwrap();
    }

    fn call(state: &DaemonState, session: &str) -> Result<Reservation, String> {
        reserve(state, session, "imperium:a/b", 1000, None)
    }

    fn daily(micro: i64) -> CloudLimits {
        CloudLimits {
            daily_micro: Some(micro),
            ..CloudLimits::default()
        }
    }

    #[tokio::test]
    async fn a_missing_or_tampered_file_blocks_until_the_caps_are_written_again() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), &Arc::new(MemorySecrets::new()));
        assert!(call(&state, "s").unwrap_err().contains("set_limits"));

        write(&state, &defaults()).unwrap();
        assert_eq!(call(&state, "s").unwrap().max_tokens, Some(1000));
        let file = limits_file(&state);
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, text.replace("25000000", "99000000")).unwrap();
        assert!(call(&state, "s").unwrap_err().contains("signature"));

        write(&state, &defaults()).unwrap();
        assert!(call(&state, "s").is_ok());
    }

    #[tokio::test]
    async fn holds_count_at_once_survive_a_restart_and_settle_at_the_charge() {
        let home = tempfile::tempdir().unwrap();
        let secrets = Arc::new(MemorySecrets::new());
        let state = daemon(home.path(), &secrets);
        write(&state, &daily(5_000)).unwrap();
        // Twenty calls at once: only the two that fit are sent.
        let held: Vec<_> = (0..20)
            .filter_map(|_| call(&state, "s").ok()?.hold)
            .collect();
        assert_eq!(held.len(), 2);

        // A call with no usage keeps its worst case, across a restart.
        release(&state, held[0], None);
        drop(state);
        let state = daemon(home.path(), &secrets);
        assert!(call(&state, "s").is_err());
        // A settled call gives back what it did not cost.
        release(&state, held[1], Some(10));
        assert!(call(&state, "s").is_ok());
    }

    #[tokio::test]
    async fn an_unpriced_model_is_refused_while_a_cap_is_set() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), &Arc::new(MemorySecrets::new()));
        write(&state, &daily(5_000_000)).unwrap();
        assert!(reserve(&state, "s", "imperium:x/y", 1, Some(1)).is_err());
        write(&state, &CloudLimits::default()).unwrap();
        let sent = reserve(&state, "s", "imperium:x/y", 1, None).unwrap();
        assert_eq!(sent.max_tokens, Some(FALLBACK_MAX_TOKENS));
    }

    #[tokio::test]
    async fn the_local_api_serves_cloud_rows_only_after_the_opt_in() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(
            paths.user_config_file(),
            "[endpoints.imperium]\nkind = \"imperium\"\n\
             api_key = { secret = \"imperium.cloud\" }\n\
             [[models.catalog]]\nid = \"c\"\nspec = \"imperium:a/b\"\n\
             location = \"cloud\"\ntier = \"standard\"\n",
        )
        .unwrap();
        let state = daemon(home.path(), &Arc::new(MemorySecrets::new()));
        let served = |state: &DaemonState| {
            crate::openai::models::candidates(state)
                .iter()
                .any(|model| model.id == "imperium:a/b")
        };
        write(&state, &defaults()).unwrap();
        assert!(!served(&state));
        write(
            &state,
            &CloudLimits {
                allow_local_api: true,
                ..defaults()
            },
        )
        .unwrap();
        assert!(served(&state));
    }

    #[test]
    fn the_signature_is_hmac_sha256() {
        // RFC 4231, test case 2.
        assert_eq!(
            hmac(b"Jefe", b"what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn the_worst_case_takes_the_dearer_reply_price_and_rounds_up() {
        assert_eq!(worst_case(1, 1, 1, 1, 1), 1);
        assert_eq!(
            worst_case(1_000_000, 1_000_000, 3_000_000, 1_000_000, 9_000_000),
            12_000_000
        );
    }
}
